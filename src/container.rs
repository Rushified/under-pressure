//! .upa container: header + front-loaded byte-offset tree index (per 1 s segment, per branch), then branch blobs.
use crate::bits::*;
use crate::frame;
use crate::lpc::tukey;
use crate::par::par_map;
use crate::spatial::{self, SpatialModel};
use crate::wav::{self, PcmReader, Seg};
use crate::{err, Result, UpaError};
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
/// Wall clock in seconds (0 on wasm32-unknown-unknown, where std::time::Instant is unavailable; the JS host times calls instead).
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub fn clock() -> f64 { use std::sync::OnceLock; static T0: OnceLock<std::time::Instant> = OnceLock::new(); T0.get_or_init(std::time::Instant::now).elapsed().as_secs_f64() }
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
pub fn clock() -> f64 { 0.0 }

pub const MAGIC: &[u8; 4] = b"UPA1";
pub const FMT_INT24: u8 = 1;
pub const FMT_F32: u8 = 2;
/// v1.2: 16-bit PCM source. Samples are carried at 24-bit scale (x << 8, so the codec's wasted-LSB shift removes the
/// padding); decoders write 16-bit output (x >> 8).
pub const FMT_INT16: u8 = 3;
pub const BR_ROOT: u8 = 0;
pub const BR_CHANNEL: u8 = 1;
pub const BR_SPATIAL: u8 = 2;
pub const ROOT_DOWNMIX: u8 = 0;
pub const ROOT_PAIR: u8 = 1;
/// v1.2: 1-channel input; the root branch IS the mono channel (single chain), played as L = R = ch0.
pub const ROOT_MONO: u8 = 2;
/// v2.3.1 (profile 0x04): float32 file whose Level 1 root is an encoder-side stereo downmix carried as an int24 stereo chain
/// (24-bit precision, same int root coding as PCM files); decoders output it as f32 = v / 2^23.
pub const ROOT_DOWNMIX_I24: u8 = 3;
pub const NONE16: u16 = 0xFFFF;
const H0: u64 = 0xcbf29ce484222325;
const HP: u64 = 0x100000001b3;

#[derive(Clone, Debug)]
pub struct Branch { pub kind: u8, pub level: u8, pub channel: u16, pub parent: u16, pub name: String }
#[derive(Clone, Debug)]
pub struct Header {
    pub sample_rate: u32, pub format: u8, pub profile: u8, pub channels: u16, pub frame_size: u32, pub frames_per_seg: u32,
    pub total_samples: u64, pub nseg: u32, pub root_mode: u8, pub root_a: u16, pub root_b: u16, pub root_pred: bool,
    pub branches: Vec<Branch>, pub presets: Vec<(String, Vec<u16>)>, pub spatial_off: u64, pub spatial_len: u64,
    /// v2.4 (profile 0x05): root-solved Level 2 channels (SPEC 9.1).
    pub solve: Vec<Solve>,
}
/// v2.4 root-solved channel: 'channel' is predicted from root side 'side' (0 = L, 1 = R) minus the other channels, with Q24 gains 'gq' (one per channel).
#[derive(Clone, Debug, PartialEq)]
pub struct Solve { pub channel: u16, pub side: u8, pub a_q: i32, pub b_q: i32, pub gq: Vec<i32> }
/// Fractional bits of a float file's solved signal relative to the int24 root grid.
pub const SOLVE_FRAC_F32: u32 = 16;
/// v2.4: the solved predictor of channel sv.channel for one segment span: (root_side * 2^-E - sum_{k != c} gq_k 2^-24 x_k) / (gq_c 2^-24),
/// E = 23 for float files (output on a 2^-(23+SOLVE_FRAC_F32) grid), E = 0 for integer files (output rounded to integers). Plain IEEE f64
/// multiply / add / divide in channel order (no fused ops, no libm), so every platform computes identical values.
#[derive(Clone, Copy)]
pub enum ChRef<'a> { I(&'a [i64]), F(&'a [u32]) }
/// v2.4: slot-R reference of a two-partner entry (side 2 with a gq value 2): that channel's decoded samples; None for single-partner entries.
/// v2.4: a partner channel's decoded samples as a solved signal: integer files as is; float32 files on the 2^-(23+SOLVE_FRAC_F32)
/// grid of 9.1 (s = round(v * 2^39), exact in binary64 for every finite f32 except the rounding itself; non-finite -> 0; clamp +-4e18).
fn partner_sig(c: Option<ChRef<'_>>, n: usize) -> Vec<i64> {
    let mut v = match c { Some(ChRef::I(x)) => x[..n.min(x.len())].to_vec(),
        Some(ChRef::F(x)) => { let sc = (1u64 << (23 + SOLVE_FRAC_F32)) as f64;
            x[..n.min(x.len())].iter().map(|&b| { let f = f32::from_bits(b); if f.is_finite() { (f as f64 * sc).round().clamp(-4.0e18, 4.0e18) as i64 } else { 0 } }).collect() }
        None => vec![] }; v.resize(n, 0); v
}
pub fn partner_r<'a>(sv: &Solve, n: usize, ch: &dyn Fn(usize) -> Option<ChRef<'a>>) -> Option<Vec<i64>> {
    if sv.side != 2 { return None; } let q = sv.gq.iter().position(|&g| g == 2)?;
    Some(partner_sig(ch(q), n))
}
pub fn solve_signal<'a>(sv: &Solve, dl: &[i64], dr: &[i64], ch: &dyn Fn(usize) -> Option<ChRef<'a>>, float: bool) -> Vec<i64> {
    let n = dl.len();
    // v2.4 partner entry (side 2): the reference is another Level 2 channel's decoded samples (integer files), gq marks the partner.
    if sv.side == 2 { let p = sv.gq.iter().position(|&g| g == 1).unwrap_or(0);
        return partner_sig(ch(p), n); }
    let c = sv.channel as usize;
    let mut acc: Vec<f64> = if sv.side == 3 {
        let af = sv.a_q as f64 / 16777216.0; let bf = sv.b_q as f64 / 16777216.0;
        if float { dl.iter().zip(dr).map(|(&l, &r)| (af * (l as f64) + bf * (r as f64)) / 8388608.0).collect() }
        else { dl.iter().zip(dr).map(|(&l, &r)| af * (l as f64) + bf * (r as f64)).collect() }
    } else {
        let d = if sv.side == 0 { dl } else { dr };
        d.iter().map(|&v| if float { v as f64 / 8388608.0 } else { v as f64 }).collect()
    };
    for (k, &g) in sv.gq.iter().enumerate() { if k == c || g == 0 { continue; } let gk = g as f64 / 16777216.0;
        match ch(k) { Some(ChRef::F(x)) => for i in 0..n.min(x.len()) { let v = f32::from_bits(x[i]); let v = if v.is_finite() { v as f64 } else { 0.0 }; acc[i] -= gk * v; },
            Some(ChRef::I(x)) => for i in 0..n.min(x.len()) { acc[i] -= gk * x[i] as f64; }, None => {} } }
    let gc = sv.gq[c] as f64 / 16777216.0; let sc = if float { (1u64 << (23 + SOLVE_FRAC_F32)) as f64 } else { 1.0 };
    acc.into_iter().map(|a| { let s = a / gc * sc; if s.is_finite() { s.round().clamp(-4.0e18, 4.0e18) as i64 } else { 0 } }).collect()
}
fn put_str(b: &mut Vec<u8>, s: &str) { let s = &s.as_bytes()[..s.len().min(255)]; b.push(s.len() as u8); b.extend_from_slice(s); }
struct Rd<'a> { b: &'a [u8], p: usize }
impl<'a> Rd<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> { if self.p + n > self.b.len() { return err("header eof"); } let s = &self.b[self.p..self.p + n]; self.p += n; Ok(s) }
    fn u8(&mut self) -> Result<u8> { Ok(self.take(1)?[0]) }
    fn u16(&mut self) -> Result<u16> { Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap())) }
    fn u32(&mut self) -> Result<u32> { Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap())) }
    fn u64(&mut self) -> Result<u64> { Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap())) }
    fn s(&mut self) -> Result<String> { let n = self.u8()? as usize; Ok(String::from_utf8_lossy(self.take(n)?).into_owned()) }
}
impl Header {
    pub fn seg_samples(&self) -> u64 { self.frame_size as u64 * self.frames_per_seg as u64 }
    pub fn index_len(&self) -> usize { self.nseg as usize * (8 + 8 * self.branches.len()) }
    pub fn bytes_per_sample(&self) -> usize { if self.format == FMT_F32 { 4 } else { 3 } }
    /// Bits per sample of the original source PCM (16, 24 or 32 float).
    pub fn source_bits(&self) -> u16 { match self.format { FMT_F32 => 32, FMT_INT16 => 16, _ => 24 } }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = Vec::new(); b.extend_from_slice(MAGIC); b.extend(1u16.to_le_bytes()); b.extend(0u16.to_le_bytes()); b.extend(0u32.to_le_bytes());
        b.extend(self.sample_rate.to_le_bytes()); b.push(self.format); b.push(self.profile); b.extend(self.channels.to_le_bytes());
        b.extend(self.frame_size.to_le_bytes()); b.extend(self.frames_per_seg.to_le_bytes()); b.extend(self.total_samples.to_le_bytes()); b.extend(self.nseg.to_le_bytes());
        b.push(self.root_mode); b.extend(self.root_a.to_le_bytes()); b.extend(self.root_b.to_le_bytes()); b.push(self.root_pred as u8);
        b.extend((self.branches.len() as u32).to_le_bytes());
        for br in &self.branches { b.push(br.kind); b.push(br.level); b.extend(br.channel.to_le_bytes()); b.extend(br.parent.to_le_bytes()); put_str(&mut b, &br.name); }
        b.extend((self.presets.len() as u16).to_le_bytes());
        for (n, l) in &self.presets { put_str(&mut b, n); b.extend((l.len() as u16).to_le_bytes()); for c in l { b.extend(c.to_le_bytes()); } }
        b.extend(self.spatial_off.to_le_bytes()); b.extend(self.spatial_len.to_le_bytes());
        if self.profile >= crate::PROFILE_V24 { b.extend((self.solve.len() as u16).to_le_bytes()); for s in &self.solve { b.extend(s.channel.to_le_bytes()); b.push(s.side); if s.side == 3 { b.extend(s.a_q.to_le_bytes()); b.extend(s.b_q.to_le_bytes()); } for g in &s.gq { b.extend(g.to_le_bytes()); } } }
        let hl = b.len() as u32; b[8..12].copy_from_slice(&hl.to_le_bytes()); b
    }
    pub fn from_bytes(b: &[u8]) -> Result<Header> {
        let mut r = Rd { b, p: 0 };
        if r.take(4)? != MAGIC { return err("not a .upa file"); }
        let ver = r.u16()?; if ver != 1 { return err("unsupported .upa version"); } r.u16()?; r.u32()?;
        let sample_rate = r.u32()?; let format = r.u8()?; let profile = r.u8()?; let channels = r.u16()?;
        if profile != crate::PROFILE_LPC_RANS && profile != crate::PROFILE_LPC_RANS_V11 && profile != crate::PROFILE_V12 && profile != crate::PROFILE_V2 && profile != crate::PROFILE_V24 { return err("unsupported codec profile"); }
        let frame_size = r.u32()?; let frames_per_seg = r.u32()?; let total_samples = r.u64()?; let nseg = r.u32()?;
        let root_mode = r.u8()?; let root_a = r.u16()?; let root_b = r.u16()?; let root_pred = r.u8()? != 0;
        let nb = r.u32()? as usize; let mut branches = Vec::new();
        for _ in 0..nb { branches.push(Branch { kind: r.u8()?, level: r.u8()?, channel: r.u16()?, parent: r.u16()?, name: r.s()? }); }
        let np = r.u16()? as usize; let mut presets = Vec::new();
        for _ in 0..np { let n = r.s()?; let k = r.u16()? as usize; let mut l = Vec::new(); for _ in 0..k { l.push(r.u16()?); } presets.push((n, l)); }
        let spatial_off = r.u64()?; let spatial_len = r.u64()?;
        let mut solve = Vec::new();
        if profile >= crate::PROFILE_V24 { let ns = r.u16()? as usize; if ns > channels as usize { return err("solve table"); }
            for _ in 0..ns { let channel = r.u16()?; let side = r.u8()?;
                let (a_q, b_q) = if side == 3 { (r.u32()? as i32, r.u32()? as i32) } else { (0, 0) };
                let mut gq = Vec::with_capacity(channels as usize); for _ in 0..channels { gq.push(r.u32()? as i32); }
                if channel >= channels || side > 3 || (side != 2 && gq[channel as usize] == 0) || (side == 3 && a_q == 0 && b_q == 0) || (side == 2 && (gq.iter().filter(|&&g| g == 1).count() != 1 || gq.iter().filter(|&&g| g == 2).count() > 1 || gq.iter().any(|&g| g != 0 && g != 1 && g != 2) || gq[channel as usize] != 0)) { return err("bad solve entry"); }
                solve.push(Solve { channel, side, a_q, b_q, gq }); } }
        if frame_size == 0 || frames_per_seg == 0 { return err("bad frame size"); }
        // v1.1 hardening: bound every size before anything is allocated from it
        if frame_size > 1 << 20 || frames_per_seg > 1 << 16 || channels == 0 || channels > 4096 || branches.is_empty() || branches.len() > 8192 { return err("header limits"); }
        if format != FMT_INT24 && format != FMT_F32 && format != FMT_INT16 { return err("bad sample format"); }
        if (format == FMT_INT16 || root_mode == ROOT_MONO) && profile < crate::PROFILE_V12 { return err("v1.2 feature in an older profile"); }
        if root_mode > ROOT_DOWNMIX_I24 || (root_mode == ROOT_MONO && channels != 1) { return err("bad root mode"); }
        if root_mode == ROOT_DOWNMIX_I24 && (profile < crate::PROFILE_V2 || format != FMT_F32) { return err("int24 downmix root needs profile 0x04 float"); }
        if sample_rate == 0 || sample_rate > 16_000_000 { return err("bad sample rate"); }
        if branches[0].kind != BR_ROOT { return err("first branch must be the stereo root"); }
        for b in &branches { if b.kind > BR_SPATIAL || (b.kind != BR_ROOT && b.channel >= channels) { return err("bad branch"); } }
        let is_l2 = |c: u16| branches.iter().any(|b| b.kind == BR_CHANNEL && b.channel == c);
        if solve.windows(2).any(|w| w[0].side != 2 && w[1].side == 2) { return err("bad solve order"); }
        let mut root_solves: Vec<&Solve> = Vec::new();
        for s in &solve { if s.side == 2 { let p = s.gq.iter().position(|&g| g != 0).unwrap_or(0) as u16;
                let ps: Vec<u16> = s.gq.iter().enumerate().filter(|(_, &g)| g != 0).map(|(k, _)| k as u16).collect(); let _ = p;
                if !root_pred || !is_l2(s.channel) || ps.iter().any(|&p| !is_l2(p) || solve.iter().any(|t| t.channel == p)) || solve.iter().filter(|t| t.channel == s.channel).count() != 1 { return err("bad partner entry"); } continue; }
            if !(root_mode == ROOT_DOWNMIX || root_mode == ROOT_DOWNMIX_I24) || !root_pred || !is_l2(s.channel)
            || solve.iter().filter(|t| t.channel == s.channel || (t.side == s.side)).count() != 1 { return err("bad solve entry"); }
            root_solves.push(s); }
        if root_solves.len() > 2 || (root_solves.len() == 2 && root_solves[0].gq[root_solves[1].channel as usize] != 0) { return err("bad solve entry"); }
        let seg = frame_size as u64 * frames_per_seg as u64;
        if total_samples > 1 << 40 || nseg as u64 != (total_samples + seg - 1) / seg { return err("segment count mismatch"); }
        Ok(Header { sample_rate, format, profile, channels, frame_size, frames_per_seg, total_samples, nseg, root_mode, root_a, root_b, root_pred, branches, presets, spatial_off, spatial_len, solve })
    }
}

/// Level 1 stereo root selection.
/// - Auto (default): 2-channel input -> Pair(0, 1) (the stereo signal IS the root; no redundant Level 2 branches);
///   1-channel input -> v1.2 mono root (ROOT_MONO: the root IS ch0, no Level 2 branch);
///   3..=8-channel input (5.1 / 7.1 beds) -> Pair(0, 1): front L/R are the Level 1 stereo root and the other channels are
///   root-predicted Level 2 branches (no redundant downmix; on real 5.1 this is ~26 pp smaller than the downmix root);
///   >8 channels, or any input with a spatial JSON or explicit layout -> Downmix.
/// - Downmix: an encoder-side stereo downmix is the root and every master channel is its own Level 2 branch.
/// - Pair(a, b): master channels a and b are the root; the other channels are Level 2 branches.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum RootMode { #[default] Auto, Downmix, Pair(u16, u16) }
impl RootMode {
    /// Resolves Auto for a given channel count (never returns Auto).
    pub fn resolve(&self, channels: usize) -> RootMode { match self { RootMode::Auto => if (2..=8).contains(&channels) { RootMode::Pair(0, 1) } else { RootMode::Downmix }, m => m.clone() } }
    /// Parses "auto", "downmix" or "pair:a,b".
    pub fn parse(s: &str) -> Option<RootMode> {
        match s.trim().to_ascii_lowercase().as_str() { "auto" | "" => Some(RootMode::Auto), "downmix" | "dm" => Some(RootMode::Downmix),
            t => { let (a, b) = t.strip_prefix("pair:")?.split_once(',')?; Some(RootMode::Pair(a.trim().parse().ok()?, b.trim().parse().ok()?)) } }
    }
}
/// Encoder speed/size level. Selects the LMS cascade presets searched per (branch, segment) chain and the frame geometry.
/// - Fast:    LMS presets 1-5, 20 ms frames x 50 per 1 s segment
/// - Default: LMS presets 1-6, 20 ms frames x 50 per 1 s segment (used when no level is given)
/// - Max:     LMS presets 1-8 (adds the 512/1024-tap cascades), 16384-sample-at-96 kHz (~170.7 ms) frames x 6 per segment
/// - Ultra (v2.4): integer multichannel (> 2 ch): one plan, ~170.7 ms frames x 6 (~1 s segments), LMS cascades of at most 512 taps
///   (ULTRA_PRESETS), partner entries with a second partner (SPEC 9.4); other material falls back to the max plans.
/// UPA_ST_PRESETS (env) or EncodeOptions::lms_presets override the preset list; frame_ms / seg_frames can still be set after.
/// v2.4 ultra LMS presets: every PRESETS7 cascade with at most 512 taps per stage (decode cost bounded; 1024/2048-tap cascades excluded).
pub const ULTRA_PRESETS: [u8; 10] = [1, 2, 3, 4, 5, 6, 7, 9, 12, 13];
/// v2.4 ultra: channel count from which the single-plan path is used (16..63 use 2 bounded plans; 3..15 compete with max plans).
pub const ULTRA_MIN_CH: usize = 64;
pub const ULTRA_COMPACT_MIN_CH: usize = 16;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Level { Fast, #[default] Default, Max, Ultra }
impl Level {
    pub const ALL: [Level; 4] = [Level::Fast, Level::Default, Level::Max, Level::Ultra];
    pub fn name(self) -> &'static str { match self { Level::Fast => "fast", Level::Default => "default", Level::Max => "max", Level::Ultra => "ultra" } }
    pub fn parse(s: &str) -> Option<Level> { match s.to_ascii_lowercase().as_str() { "fast" => Some(Level::Fast), "default" | "" => Some(Level::Default), "max" => Some(Level::Max), "ultra" => Some(Level::Ultra), _ => None } }
    /// LMS cascade presets (crate::lms::PRESETS7, 1-based) searched for integer chains.
    pub fn lms_presets(self) -> Vec<u8> { match self { Level::Fast => vec![1, 2, 3, 4, 5], Level::Default => (1..=7).collect(), Level::Max => (1..=8).collect(), Level::Ultra => ULTRA_PRESETS.to_vec() } }
    pub fn frame_ms(self) -> f64 { match self { Level::Max | Level::Ultra => 16384.0 / 96.0, _ => 20.0 } }
    pub fn seg_frames(self) -> u32 { match self { Level::Max | Level::Ultra => 6, _ => 50 } }
    /// The plans of this level for the options o (o's other settings kept, level replaced).
    pub fn plans_for(self, o: &EncodeOptions, bits: u16, float: bool, nch: usize, bed_pair: Option<(u16, u16)>) -> Vec<EncodeOptions> {
        let mut m = o.clone(); m.level = self; m.plans(bits, float, nch, bed_pair) }
}
#[derive(Clone, Debug)]
pub struct EncodeOptions { pub frame_ms: f64, pub seg_frames: u32, pub root: RootMode, pub root_pred: bool, pub layout_az: Option<Vec<f64>>,
    pub spatial_json: Option<String>, pub max_seconds: Option<f64>, pub threads: usize, pub max_order: usize, pub presets: Vec<(String, Vec<u16>)>,
    /// Encoder level (LMS preset ceiling); see Level. Use EncodeOptions::with_level / set_level to also apply its frame geometry.
    pub level: Level,
    /// Explicit LMS preset list (1..=8); overrides both the level and UPA_ST_PRESETS when Some.
    pub lms_presets: Option<Vec<u8>>,
    /// v2.3.1 material-targeted tuning: when true, encode_file picks frame geometry, LMS presets and the root from the
    /// level AND the input (16-bit / 24-bit / 32-bit float, channel count, spatial JSON). Set by with_level / set_level.
    pub material_tuning: bool,
    /// v2.3.1 Level 1 stereo-mode search depth (frame::encode_root_chain_t exact: 0 estimate, 1 probe, 2 probe+estimate full, 3 all four).
    pub stereo_search: u8,
    /// v2.3.1: precision of the int downmix root of float files (24 default; 16 = 16-bit-grid preview root, much smaller).
    pub root_bits: u32,
    /// v2.4: optional per-channel descriptors (merged with ADM chna/axml if present in the input WAV).
    pub descriptors: Vec<crate::adm::ChanDesc> }
impl Default for EncodeOptions {
    fn default() -> Self { EncodeOptions { frame_ms: 20.0, seg_frames: 50, root: RootMode::Auto, root_pred: true, layout_az: None, spatial_json: None,
        max_seconds: None, threads: crate::par::threads_default(), max_order: 32, presets: vec![], level: Level::Default, lms_presets: None, material_tuning: false, stereo_search: 1, root_bits: 24, descriptors: vec![] } }
}
impl EncodeOptions {
    pub fn with_level(level: Level) -> Self { let mut o = EncodeOptions::default(); o.set_level(level); o }
    /// Sets the level and its frame geometry (frame_ms, seg_frames).
    pub fn set_level(&mut self, level: Level) { self.level = level; self.frame_ms = level.frame_ms(); self.seg_frames = level.seg_frames(); self.material_tuning = true; }
    /// v2.3.1 candidate encode plans for this level and input material (encode_file keeps the smallest result).
    /// fast    = master of 16-bit: long 170.7 ms frames x 6 (fewer frame headers, warmer chains), the full LMS search
    ///           (presets 1-8, slower encode, decode cost unchanged in practice) + the root wasted-LSB pre-shift; other material keeps the light 1.2.1 fast path (presets 1-5, 20 ms).
    /// default = general master: 16-bit -> the fast 16-bit path with presets 1-6; 24-bit -> 20 ms frames, presets 1-7;
    ///           32-bit float / multichannel spatial -> float-chain stereo root on the bed front pair (no redundant downmix).
    /// max     = 24-bit+ / float / spatial: every plan of default plus long-frame + 1024-tap plans, and a root search
    ///           (bed pair vs downmix for integer spatial); the smallest file wins, so max never trails default.
    pub fn plans(&self, bits: u16, float: bool, nch: usize, bed_pair: Option<(u16, u16)>) -> Vec<EncodeOptions> {
        let _ = bed_pair;
        let long = (16384.0 / 96.0, 6u32); let long24 = (16384.0 / 96.0, 24u32); let mid = (8192.0 / 96.0, 12u32); let short = (20.0, 50u32);
        let mk = |g: (f64, u32), p: Vec<u8>, ss: u8| { let mut o = self.clone(); o.frame_ms = g.0; o.seg_frames = g.1; if o.lms_presets.is_none() { o.lms_presets = Some(p); } o.stereo_search = ss; o.material_tuning = false; o };
        // R6: the long magnitude-adaptive presets (12/14/15, 512-2048 taps) are max-only (decode speed); 16-bit fast/default add the medium 256-tap preset 13.
        let all: Vec<u8> = (1..=crate::lms::PRESETS7.len() as u8).collect(); let f16: Vec<u8> = vec![1, 2, 3, 4, 5, 6, 7, 8, 13];
        match self.level {
            Level::Fast => if bits == 16 { vec![mk(long, f16, 1)] } else { vec![mk(short, vec![1, 2, 3, 4, 5], 1)] },
            Level::Default => if bits == 16 { vec![mk(long, vec![1, 2, 3, 4, 5, 6, 13], 1)] } else if float { vec![mk(short, vec![1, 2, 3, 5], 1)] } else { vec![mk(short, (1..=7).collect(), 1)] },
            // max: every geometry, full presets, probe + estimate stereo modes fully coded; plans run concurrently
            // R5: max adds a long-segment plan (170.7 ms x 24 = 4 s chains) so the 1-2k-tap LMS stages converge further
            // v2.4 ultra: one short-segment plan for integer multichannel (partners carry the cross-channel gain, no plan search);
            // stereo / mono use the max plans (size == max); multichannel float32 uses the same rules as integer since float partners.
            Level::Ultra if nch >= ULTRA_MIN_CH => vec![mk(long, ULTRA_PRESETS.to_vec(), 2)],
            // 16..63 channels: 2 bounded-RAM plans (1 s ultra <=512 taps + 10 s full-preset, both with two-partner search; no whole-file 4 GB plans).
            Level::Ultra if nch >= ULTRA_COMPACT_MIN_CH => vec![mk(long, ULTRA_PRESETS.to_vec(), 2), mk((long.0, 60u32), all.clone(), 2)],
            // 3..15 channels: the ultra plan competes with the max plans (run as max, no second partner); smallest wins, so size <= max.
            Level::Ultra if nch > 2 => { let mut v: Vec<EncodeOptions> = Level::Max.plans_for(self, bits, float, nch, bed_pair);
                v.push(mk(long, ULTRA_PRESETS.to_vec(), 2)); v }
            Level::Max | Level::Ultra => { let mut v = if float && nch > 2 { vec![mk(short, all.clone(), 2), mk(long, all.clone(), 2)] } else { vec![mk(long, all.clone(), 2), mk(long24, all.clone(), 2), mk(mid, all.clone(), 2), mk(short, all.clone(), 2)] };
                // R9: mono and multichannel (not stereo) add long / whole-file segment plans: chains adapt further; smallest plan wins.
                // UPA_NO_LONGSEG=1 disables them. Encoder-only change, the format is unchanged.
                // v2.4 refinement: multichannel float32 (> 2 ch) does not add the long / whole-file segment plans: on 7.2.4 #100
                // they lost to the 20 ms x 50 plan and each cost 2.5-2.7 GB RSS (max peak 7.3 GB). UPA_LONGSEG_FLOAT=1 restores them.
                let skip_float_mc = float && nch > 2 && std::env::var_os("UPA_LONGSEG_FLOAT").is_none();
                if (nch == 1 || nch > 2) && !skip_float_mc && std::env::var_os("UPA_NO_LONGSEG").is_none() { for g in [(long.0, 60u32), (long.0, 4000), (short.0, 500), (short.0, 30000), (mid.0, 700)] { v.push(mk(g, all.clone(), 2)); } }
                v },
        }
    }
    /// Effective LMS presets for 24-bit integer chains: lms_presets > UPA_ST_PRESETS > level.
    pub fn int_lms_presets(&self) -> Vec<u8> {
        let v = self.lms_presets.clone().or_else(crate::frame::env_presets).unwrap_or_else(|| self.level.lms_presets());
        v.into_iter().filter(|&p| p >= 1 && p as usize <= crate::lms::PRESETS7.len()).collect()
    }
    /// Effective LMS presets for 32-bit float integer-part chains: explicit/env override if set, else the short cascades 1,2,3,5 within the level.
    pub fn float_lms_presets(&self) -> Vec<u8> {
        if self.lms_presets.is_some() || crate::frame::env_presets().is_some() { return self.int_lms_presets(); }
        let lv = self.level.lms_presets(); [1u8, 2, 3, 5].into_iter().filter(|p| lv.contains(p)).collect()
    }
}
#[derive(Debug, Default, Clone)]
pub struct EncodeStats { pub bytes: u64, pub pcm_bytes: u64, pub secs: f64, pub total_samples: u64, pub frame_size: u32, pub overhead_bytes: u64, pub spatial_static_bytes: u64, pub branch_bytes: Vec<(String, u64)>, pub downmix_master_gain: f64,
    /// Mode-8 (stateful) integer channel frames per selected LMS preset: [0] = no LMS, [p] = PRESETS7 preset p.
    pub lms_preset_frames: [u64; 9] }

fn pan(az: f64) -> (f64, f64) { let s = az.to_radians().sin().clamp(-1.0, 1.0); let th = (s + 1.0) * std::f64::consts::FRAC_PI_4; (th.sin(), th.cos()) }
struct Downmix { stat: Vec<(f64, f64)>, dynm: Vec<Option<(Vec<f64>, Vec<f64>)>>, md_rate: u64, master: f64 }
impl Downmix {
    fn new(nch: usize, layout: &Option<Vec<f64>>, sp: Option<&SpatialModel>) -> Downmix {
        let mut stat: Vec<(f64, f64)> = (0..nch).map(|c| if nch == 1 { (0.7071, 0.7071) } else if c % 2 == 0 { pan(30.0) } else { pan(-30.0) }).collect();
        let mut dynm = vec![None; nch]; let mut md_rate = 0;
        if let Some(l) = layout { for (c, &az) in l.iter().enumerate().take(nch) { stat[c] = pan(az); } }
        if let Some(sp) = sp { md_rate = sp.md_rate;
            for &(c, az, lfe) in &sp.bed { if (c as usize) < nch { stat[c as usize] = if lfe { (0.0, 0.0) } else { pan(az) }; } }
            for (c, az, g) in &sp.obj_pan { if (*c as usize) < nch && md_rate > 0 { dynm[*c as usize] = Some((az.clone(), g.clone())); } } }
        let active = (0..nch).filter(|&c| stat[c].0 + stat[c].1 > 0.0 || dynm[c].is_some()).count().max(1);
        Downmix { stat, dynm, md_rate, master: 1.0 / (active as f64).sqrt() }
    }
    fn mix(&self, seg: &Seg, start: u64, cnt: usize, sr: u32, threads: usize) -> (Vec<f64>, Vec<f64>) {
        let nch = match seg { Seg::I(v) => v.len(), Seg::F(v) => v.len() };
        let chunk = (cnt + threads - 1) / threads.max(1);
        let parts = par_map(threads.max(1), threads, |t| {
            let a = (t * chunk).min(cnt); let b = ((t + 1) * chunk).min(cnt); let mut l = vec![0f64; b - a]; let mut r = vec![0f64; b - a];
            let mut i = a;
            while i < b {
                let (k, e) = if self.md_rate > 0 { let k = ((start + i as u64) as u128 * self.md_rate as u128 / sr as u128) as u64;
                    let nb = (((k + 1) as u128 * sr as u128 + self.md_rate as u128 - 1) / self.md_rate as u128) as u64; (k as usize, ((nb - start) as usize).min(b).max(i + 1)) } else { (0, b) };
                for c in 0..nch {
                    let (gl, gr) = match &self.dynm[c] { Some((az, g)) => { let kk = k.min(az.len() - 1); let gg = if g.is_empty() { 1.0 } else { g[k.min(g.len() - 1)] }; let p = pan(az[kk]); (p.0 * gg, p.1 * gg) } None => self.stat[c] };
                    if gl == 0.0 && gr == 0.0 { continue; }
                    match seg { Seg::I(v) => for j in i..e { let x = v[c][j] as f64; l[j - a] += gl * x; r[j - a] += gr * x; },
                                Seg::F(v) => for j in i..e { let x = f32::from_bits(v[c][j]) as f64; l[j - a] += gl * x; r[j - a] += gr * x; } }
                }
                i = e;
            }
            (l, r)
        });
        let mut l = Vec::with_capacity(cnt); let mut r = Vec::with_capacity(cnt);
        for (pl, pr) in parts { l.extend(pl.iter().map(|x| x * self.master)); r.extend(pr.iter().map(|x| x * self.master)); }
        (l, r)
    }
}
enum RootSig { I(Vec<i64>, Vec<i64>), F(Vec<u32>, Vec<u32>) }
fn h_i(mut h: u64, x: &[i64]) -> u64 { for &v in x { h = (h ^ (v as u64)).wrapping_mul(HP); } h }
fn h_f(mut h: u64, x: &[u32]) -> u64 { for &v in x { h = (h ^ v as u64).wrapping_mul(HP); } h }
fn fold(hs: &[u64]) -> u32 { let mut s = H0; for &h in hs { s = (s ^ h).wrapping_mul(HP).rotate_left(17); } (s ^ (s >> 32)) as u32 }

/// v2.4 P2: encoder memory budget in bytes: UPA_MEM_MB, else half of /proc/meminfo MemAvailable, else 4 GiB.
pub fn mem_budget_bytes() -> u64 {
    if let Some(m) = std::env::var("UPA_MEM_MB").ok().and_then(|v| v.parse::<u64>().ok()) { return m.max(64) << 20; }
    #[cfg(target_os = "linux")] { if let Ok(s) = std::fs::read_to_string("/proc/meminfo") { for l in s.lines() { if let Some(r) = l.strip_prefix("MemAvailable:") {
        if let Some(kb) = r.split_whitespace().next().and_then(|x| x.parse::<u64>().ok()) { return (kb << 10) / 10 * 8; } } } } }
    4 << 30
}
/// v2.4 P2: rough working set of one encode_file_raw plan (input segment batch as i64/u32 + per-thread chain buffers + output).
fn plan_mem_est(p: &EncodeOptions, info: &crate::wav::WavInfo, nch: usize, th: usize) -> u64 {
    let sr = info.sample_rate as f64; let total = info.data_len / info.block_align.max(1) as u64;
    let fs = ((sr * p.frame_ms / 1000.0).round().max(16.0)) as u64; let seg = (fs * p.seg_frames as u64).min(total.max(1));
    let seg_mem = seg * (nch as u64 + 2) * 16;
    let batch = if info.float { seg * (nch as u64 + 2) * 12 } else { let kb = ((16 * th.max(1) + nch) / nch.max(1)).clamp(1, 64) as u64; (kb * seg_mem).min((768u64 << 20).max(seg_mem)) * 3 / 2 };
    batch + seg * 24 * (th.max(1).min(nch) as u64) + (64 << 20)
}
fn chref(c: &Chan) -> ChRef<'_> { match c { Chan::I(v) => ChRef::I(v), Chan::F(v) => ChRef::F(v) } }
/// v2.4: expand a branch selection for Solve entries. A needed root-solved channel (side 0/1) needs the root and every other channel;
/// a needed partner-predicted channel (side 2) needs its partner's branch (partners are never solve targets, so depth is 1).
pub fn hdr_expand_needs(h: &Header, need: &mut [bool]) {
    let mut all = false; let mut add = vec![];
    for (b, br) in h.branches.iter().enumerate() { if !need[b] || br.kind != BR_CHANNEL { continue; }
        for s in h.solve.iter().filter(|s| s.channel == br.channel) {
            if s.side != 2 { all = true; } else { for (p, _) in s.gq.iter().enumerate().filter(|(_, &g)| g != 0) {
                if let Some(pb) = h.branches.iter().position(|x| x.kind == BR_CHANNEL && x.channel as usize == p) { add.push(pb); } } } } }
    if all { for (b, br) in h.branches.iter().enumerate() { if br.kind == BR_CHANNEL || br.kind == BR_ROOT { need[b] = true; } } }
    for b in add { need[b] = true; }
}
fn seg_energy(sg: &Seg, e: &mut [f64]) { match sg { Seg::I(v) => for (c, x) in v.iter().enumerate() { e[c] += x.iter().map(|&a| (a as f64) * (a as f64)).sum::<f64>(); },
    Seg::F(v) => for (c, x) in v.iter().enumerate() { e[c] += x.iter().map(|&b| { let a = f32::from_bits(b) as f64; if a.is_finite() { a * a } else { 0.0 } }).sum::<f64>(); } } }
/// v2.4: pick root-solved channels. Score = log(rms_c * g_c) (bits saved grow with level and gain). Ordered pair (first, second) needs first.gq[second] == 0.
/// v2.4 partner pre-screen (encoder only). A partner replaces the channel's root predictor input ([L, R] -> [s, s]), so a pair is worth it
/// only when the partner predicts the channel better than the root does. On 3 probe windows of 1 s of second-difference signals:
/// E_root = residual energy of the channel after least squares on the root signals (rw = per-channel root L/R weights; none = no root),
/// E_p = |t|^2 (1 - rho^2) for partner p; gain = 0.5 log2(E_root / E_p) bits/sample. Greedy by gain over directed pairs with
/// gain >= UPA_PARTNER_MIN (default 0.25): a channel becomes a target when it is neither a target nor a partner and its partner is not a
/// target (tree depth 1).
fn choose_partners(inp: &str, l2: &[bool], total: u64, sr: u32, rw: Option<&[(f64, f64)]>, two: Option<f64>) -> Result<Vec<(usize, usize, Option<usize>)>> {
    let nch = l2.len(); let w = (sr as u64).min(total / 3).max(1); let mut rdr = PcmReader::open(inp)?;
    let mut sig: Vec<Vec<f64>> = vec![vec![]; nch];
    for k in 0..3u64 { let st = (total.saturating_sub(w)) * (2 * k + 1) / 6; match rdr.read_seg(st, w as usize, 1)? {
        Seg::I(v) => for c in 0..nch { let x = &v[c]; for i in 2..x.len() { sig[c].push((x[i] - 2 * x[i - 1] + x[i - 2]) as f64); } },
        Seg::F(v) => for c in 0..nch { let x: Vec<f64> = v[c].iter().map(|&b| { let f = f32::from_bits(b); if f.is_finite() { f as f64 } else { 0.0 } }).collect();
            for i in 2..x.len() { sig[c].push(x[i] - 2.0 * x[i - 1] + x[i - 2]); } } } }
    let n = sig.iter().map(|s| s.len()).min().unwrap_or(0);
    let dot = |a: &[f64], b: &[f64]| -> f64 { a[..n].iter().zip(&b[..n]).map(|(x, y)| x * y).sum() };
    let en: Vec<f64> = sig.iter().map(|s| dot(s, s)).collect();
    let eroot: Vec<f64> = match rw { None => en.clone(), Some(rw) => {
        let mut rl = vec![0f64; n]; let mut rr = vec![0f64; n];
        for c in 0..nch { let (gl, gr) = rw[c]; if gl == 0.0 && gr == 0.0 { continue; } for i in 0..n { rl[i] += gl * sig[c][i]; rr[i] += gr * sig[c][i]; } }
        let (a11, a12, a22) = (dot(&rl, &rl), dot(&rl, &rr), dot(&rr, &rr)); let det = a11 * a22 - a12 * a12;
        (0..nch).map(|c| { let (b1, b2) = (dot(&sig[c], &rl), dot(&sig[c], &rr));
            let expl = if det.abs() > 1e-9 * (a11 * a22).max(1e-300) { (a22 * b1 * b1 - 2.0 * a12 * b1 * b2 + a11 * b2 * b2) / det }
                else if a11 > 0.0 { b1 * b1 / a11 } else if a22 > 0.0 { b2 * b2 / a22 } else { 0.0 };
            (en[c] - expl).max(en[c] * 1e-6) }).collect() } };
    let thr: f64 = std::env::var("UPA_PARTNER_MIN").ok().and_then(|v| v.parse().ok()).unwrap_or(0.25);
    let mut pairs = vec![];
    for a in 0..nch { if !l2[a] || en[a] <= 0.0 { continue; } for b in a + 1..nch { if !l2[b] || en[b] <= 0.0 { continue; }
        let d = dot(&sig[a], &sig[b]); let r2 = (d * d / (en[a] * en[b])).min(1.0 - 1e-6);
        for (t, p) in [(a, b), (b, a)] { let g = 0.5 * (eroot[t] / (en[t] * (1.0 - r2))).log2(); if g >= thr { pairs.push((g, t, p)); } } } }
    pairs.sort_by(|x, y| y.0.partial_cmp(&x.0).unwrap());
    let mut target = vec![false; nch]; let mut hub = vec![false; nch]; let mut out = vec![];
    for (g, t, p) in pairs { if !target[t] && !hub[t] && !target[p] { target[t] = true; hub[p] = true; out.push((t, p, None));
        if std::env::var_os("UPA_PARTNER_DEBUG").is_some() { eprintln!("partner ch{} <- ch{} gain {:.2} bit", t, p, g); } } }
    // ultra: a second partner q (slot R) when least squares on (p, q) beats p alone by >= thr2 bits (Gram terms over the same probes)
    if let Some(thr2) = two { for e in out.iter_mut() { let (t, p, _) = *e; let (gpp, gtp) = (en[p], dot(&sig[t], &sig[p]));
        let e1 = (en[t] - gtp * gtp / gpp).max(en[t] * 1e-6); let mut best: Option<(f64, usize)> = None;
        for q in 0..nch { if q == t || q == p || !l2[q] || target[q] || en[q] <= 0.0 { continue; }
            let (gqq, gpq, gtq) = (en[q], dot(&sig[p], &sig[q]), dot(&sig[t], &sig[q])); let det = gpp * gqq - gpq * gpq; if det <= 1e-9 * gpp * gqq { continue; }
            let e2 = (en[t] - (gqq * gtp * gtp - 2.0 * gpq * gtp * gtq + gpp * gtq * gtq) / det).max(en[t] * 1e-6); let g2 = 0.5 * (e1 / e2).log2();
            if g2 >= thr2 && best.map_or(true, |b| g2 > b.0) { best = Some((g2, q)); } }
        if let Some((g2, q)) = best { hub[q] = true; e.2 = Some(q); if std::env::var_os("UPA_PARTNER_DEBUG").is_some() { eprintln!("partner2 ch{} <- ch{} +{:.2} bit", t, q, g2); } } } }
    Ok(out)
}
fn choose_solve(d: &Downmix, energy: &[f64], is_int: bool) -> Vec<Solve> {
    let nch = energy.len(); if nch < 3 { return vec![]; }
    let scale = if is_int { d.master * 16777216.0 } else { d.master * 2.0 };
    let gq: Vec<Vec<i32>> = (0..2).map(|s| (0..nch).map(|k| { let g = if s == 0 { d.stat[k].0 } else { d.stat[k].1 }; let q = (g * scale).round(); if q.abs() < 2147483647.0 { q as i32 } else { 0 } }).collect()).collect();
    let sc = |s: usize, c: usize| -> Option<f64> { let g = gq[s][c] as f64 / scale; if gq[s][c] <= 0 || energy[c] <= 0.0 || g < 0.2 { None } else { Some((energy[c].sqrt() * g).ln()) } };
    let mut best: Option<(f64, Vec<Solve>)> = None;
    for s1 in 0..2 { for c1 in 0..nch { let Some(a) = sc(s1, c1) else { continue };
        let one = vec![Solve { channel: c1 as u16, side: s1 as u8, a_q: 0, b_q: 0, gq: gq[s1].clone() }];
        if best.as_ref().map_or(true, |b| b.1.len() < 2 && a > b.0) { best = Some((a, one.clone())); }
        let s2 = 1 - s1; for c2 in 0..nch { if c2 == c1 || gq[s1][c2] != 0 { continue; } let Some(b2) = sc(s2, c2) else { continue };
            let mut two = one.clone(); two.push(Solve { channel: c2 as u16, side: s2 as u8, a_q: 0, b_q: 0, gq: gq[s2].clone() });
            if best.as_ref().map_or(true, |b| b.1.len() < 2 || a + b2 > b.0) { best = Some((a + b2, two)); } } } }
    // v2.4 joint 2x2 root-solve (side 3): eliminate c2 from a*L + b*R so c1 depends only on (L, R) and {k != c1, c2}, then solve c2 from L or R.
    if std::env::var_os("UPA_NO_SOLVE22").is_none() {
        for c1 in 0..nch { if energy[c1] <= 0.0 { continue; }
            for c2 in 0..nch { if c2 == c1 || energy[c2] <= 0.0 { continue; }
                let (gl2, gr2) = d.stat[c2]; let s2 = if gr2.abs() >= gl2.abs() { 1 } else { 0 };
                let Some(b2) = sc(s2, c2) else { continue };
                if gq[1 - s2][c2] == 0 { continue; } // already covered by side 0/1 exact pair
                let norm = gr2.hypot(gl2); if norm < 1e-12 { continue; }
                let a_q = ((gr2 / norm) * 16777216.0).round() as i32;
                let b_q = ((-gl2 / norm) * 16777216.0).round() as i32;
                if a_q == 0 && b_q == 0 { continue; }
                let (af, bf) = (a_q as f64 / 16777216.0, b_q as f64 / 16777216.0);
                let ab_norm = af.hypot(bf);
                let mut gq1 = vec![0i32; nch]; let mut ok = true;
                for k in 0..nch { if k == c2 { continue; }
                    let q = ((af * d.stat[k].0 + bf * d.stat[k].1) * scale).round();
                    if q.abs() >= 2147483647.0 { ok = false; break; } gq1[k] = q as i32; }
                if !ok || gq1[c1] == 0 { continue; }
                let g1 = (gq1[c1] as f64 / scale).abs() / ab_norm;
                if g1 < 0.2 { continue; }
                let score = (energy[c1].sqrt() * g1).ln() + b2;
                if best.as_ref().map_or(true, |b| b.1.len() < 2 || score > b.0) {
                    best = Some((score, vec![
                        Solve { channel: c1 as u16, side: 3, a_q, b_q, gq: gq1 },
                        Solve { channel: c2 as u16, side: s2 as u8, a_q: 0, b_q: 0, gq: gq[s2].clone() },
                    ]));
                }
            }
        }
    }
    best.map(|b| b.1).unwrap_or_default()
}
/// Encode a WAV file. With material_tuning (any --level), runs the level's v2.3.1 plans for this input and keeps the smallest.
pub fn encode_file(inp: &str, outp: &str, o: &EncodeOptions) -> Result<EncodeStats> {
    if !o.material_tuning { return encode_file_raw(inp, outp, o); }
    let t0 = clock();
    let info = PcmReader::open(inp)?.info.clone(); let nch = info.channels as usize;
    let bed_pair = match &o.spatial_json { Some(p) => { let sp = SpatialModel::build(&std::fs::read_to_string(p)?, nch)?;
        let pick = |az: f64| sp.bed.iter().filter(|b| !b.2 && (b.0 as usize) < nch).min_by(|a, b| (a.1 - az).abs().partial_cmp(&(b.1 - az).abs()).unwrap()).map(|b| b.0);
        match (pick(30.0), pick(-30.0)) { (Some(a), Some(b)) if a != b => Some((a, b)), _ => Some((0, 1)) } } None => None };
    // v2.3.1 R4: JX only where R3 measured a gain (16-bit, float, and 24-bit at max only; never mono); fast/default try fewer pairings.
    crate::frame::JX_ON.store(nch > 1 && (info.float || info.bits != 24 || matches!(o.level, Level::Max | Level::Ultra)), std::sync::atomic::Ordering::Relaxed);
    crate::frame::JX_STRIDE.store(if matches!(o.level, Level::Max | Level::Ultra) { 1 } else { 2 }, std::sync::atomic::Ordering::Relaxed);
    crate::frame::JX_PAIRS.store(if matches!(o.level, Level::Max | Level::Ultra) { 0xF } else { FAST_JX_PAIRS }, std::sync::atomic::Ordering::Relaxed);
    let plans = o.plans(info.bits, info.float, nch, bed_pair);
    if plans.len() == 1 { let mut st = encode_file_raw(inp, outp, &plans[0])?; st.secs = clock() - t0; return Ok(st); }
    // v2.3.1 round 2: plans run concurrently. The thread budget is split across plans (no oversubscription); the plan workers
    // use par_map over (segment, branch) chains and the root stereo search uses the per-plan budget for its candidate chains.
    let np = plans.len(); let th = o.threads.max(1); let per = ((th + np - 1) / np).max(1);
    let tmps: Vec<String> = (0..np).map(|i| format!("{}.plan{}.tmp", outp, i)).collect();
    // v2.4 P2: plans run under a memory budget (UPA_MEM_MB, default 80% of MemAvailable): a plan starts only when its estimated
    // working set fits next to the running ones (or nothing else runs). Plans that alone exceed the budget are skipped unless
    // they are the smallest one. Same plans, same bytes; only the schedule (and peak RSS) changes.
    let budget = mem_budget_bytes(); let est: Vec<u64> = plans.iter().map(|p| plan_mem_est(p, &info, nch, per)).collect();
    let min_est = est.iter().copied().min().unwrap_or(0);
    let run: Vec<bool> = est.iter().map(|&m| m <= budget || m == min_est).collect();
    if std::env::var_os("UPA_MEM_DEBUG").is_some() { eprintln!("mem budget {} MB, plan est MB {:?}", budget >> 20, est.iter().map(|m| m >> 20).collect::<Vec<_>>()); }
    let res: Vec<Result<EncodeStats>> = if std::env::var("UPA_SERIAL_PLANS").is_ok() || th == 1 { plans.iter().zip(&tmps).zip(&run).map(|((p, t), &r)| if r { encode_file_raw(inp, t, p) } else { err("plan over memory budget") }).collect() } else {
        let gate = (std::sync::Mutex::new(0u64), std::sync::Condvar::new()); let gate = &gate;
        std::thread::scope(|sc| { let hs: Vec<_> = plans.iter().zip(&tmps).zip(est.iter().zip(&run)).map(|((p, t), (&m, &r))| { let mut p = p.clone(); p.threads = per; sc.spawn(move || {
                if !r { return err("plan over memory budget"); }
                { let mut u = gate.0.lock().unwrap_or_else(|e| e.into_inner()); while *u > 0 && *u + m > budget { u = gate.1.wait(u).unwrap_or_else(|e| e.into_inner()); } *u += m; }
                let out = encode_file_raw(inp, t, &p);
                { let mut u = gate.0.lock().unwrap_or_else(|e| e.into_inner()); *u -= m; } gate.1.notify_all(); out }) }).collect();
            hs.into_iter().map(|h| h.join().unwrap_or_else(|_| err("plan panicked"))).collect() }) };
    let mut best: Option<(EncodeStats, usize)> = None; let mut first_err = None;
    for (i, r) in res.into_iter().enumerate() { match r { Ok(st) => { if best.as_ref().map_or(true, |b| st.bytes < b.0.bytes) { best = Some((st, i)); } } Err(e) => { first_err.get_or_insert(e); } } }
    let out = match best { Some((mut st, i)) => { std::fs::rename(&tmps[i], outp)?; st.secs = clock() - t0; Ok(st) } None => Err(first_err.unwrap()) };
    for t in &tmps { let _ = std::fs::remove_file(t); }
    out
}
fn encode_file_raw(inp: &str, outp: &str, o: &EncodeOptions) -> Result<EncodeStats> {
    let t0 = clock();
    let mut rdr = PcmReader::open(inp)?; let info = rdr.info.clone();
    let format = if info.float && info.bits == 32 { FMT_F32 } else if !info.float && info.bits == 24 { FMT_INT24 } else if !info.float && info.bits == 16 { FMT_INT16 } else { return err(format!("unsupported sample format: {}-bit float={}", info.bits, info.float)); };
    let nch = info.channels as usize; let sr = info.sample_rate; let th = o.threads.max(1);
    let mut total = info.data_len / info.block_align as u64;
    if let Some(s) = o.max_seconds { total = total.min((s * sr as f64).round() as u64); }
    let fs = ((sr as f64) * o.frame_ms / 1000.0).round().max(16.0) as usize;
    let seg = fs as u64 * o.seg_frames as u64; let nseg = ((total + seg - 1) / seg) as u32;
    let orig_sj = match &o.spatial_json { Some(p) => Some(std::fs::read_to_string(p)?), None => None };
    let adm_chunks = wav::read_adm_chunks(inp).unwrap_or_default();
    let mut descs = crate::adm::parse_adm_descriptors(&adm_chunks, nch as u16);
    if let Some(sj) = &orig_sj {
        for d in crate::adm::extract_descriptors(sj) {
            if let Some(pos) = descs.iter().position(|x| x.channel == d.channel) { descs[pos] = d; } else { descs.push(d); }
        }
    }
    for d in &o.descriptors {
        if let Some(pos) = descs.iter().position(|x| x.channel == d.channel) { descs[pos] = d.clone(); } else { descs.push(d.clone()); }
    }
    descs.sort_by_key(|d| d.channel);
    let merged_sj = crate::adm::merge_into_spatial_json(orig_sj.as_deref(), &descs, &adm_chunks)?;
    let adm_kfs = crate::adm::parse_adm_keyframes(&adm_chunks, nch as u16);
    let merged_sj = crate::adm::merge_adm_keyframes_into_spatial_json(merged_sj.as_deref(), &adm_kfs, &descs, total as f64 / sr as f64)?;
    let sp = match &merged_sj { Some(s) => Some(SpatialModel::build(s, nch)?), None => None };
    let is_int = format != FMT_F32;
    let mono_root = nch == 1 && o.root == RootMode::Auto;
    let resolved = if o.root == RootMode::Auto && nch > 2 && (sp.is_some() || o.layout_az.is_some()) { RootMode::Downmix } else { o.root.resolve(nch) };
    let (root_mode, ra, rb) = if mono_root { (ROOT_MONO, 0u16, 0u16) } else { match resolved { RootMode::Downmix | RootMode::Auto => (ROOT_DOWNMIX, NONE16, NONE16),
        RootMode::Pair(a, b) => { if a as usize >= nch || b as usize >= nch || a == b { return err("bad root pair"); } (ROOT_PAIR, a, b) } } };
    let root_mode = if root_mode == ROOT_DOWNMIX && !is_int && I24_ROOT.load(std::sync::atomic::Ordering::Relaxed) { ROOT_DOWNMIX_I24 } else { root_mode };
    let mut branches = vec![Branch { kind: BR_ROOT, level: 1, channel: NONE16, parent: NONE16, name: if root_mode == ROOT_MONO { "L1 Mono Root (ch0)".into() } else if root_mode == ROOT_PAIR { format!("L1 Stereo Root (ch{}+ch{})", ra, rb) } else { "L1 Stereo Root (downmix)".into() } }];
    let mut ch_branch = vec![0u16; nch];
    for c in 0..nch { if root_mode == ROOT_MONO || root_mode == ROOT_PAIR && (c as u16 == ra || c as u16 == rb) { continue; } ch_branch[c] = branches.len() as u16; branches.push(Branch { kind: BR_CHANNEL, level: 2, channel: c as u16, parent: 0, name: format!("L2 ch{}", c) }); }
    let n_audio = branches.len();
    let leaf_chans: Vec<u16> = sp.as_ref().map(|s| s.leaf_channels()).unwrap_or_default();
    for &c in &leaf_chans { branches.push(Branch { kind: BR_SPATIAL, level: 3, channel: c, parent: ch_branch[c as usize], name: format!("L3 spatial ch{}", c) }); }
    let mut dm = if root_mode == ROOT_DOWNMIX || root_mode == ROOT_DOWNMIX_I24 { Some(Downmix::new(nch, &o.layout_az, sp.as_ref())) } else { None };
    let mut energy = vec![0f64; nch];
    if let Some(d) = &mut dm { if is_int {
        d.master = 1.0; let mut peak = 0f64;
        for s in 0..nseg as u64 { let st = s * seg; let cnt = (total - st).min(seg) as usize; let sg = rdr.read_seg(st, cnt, th)?; let (l, r) = d.mix(&sg, st, cnt, sr, th);
            seg_energy(&sg, &mut energy); for v in l.iter().chain(r.iter()) { peak = peak.max(v.abs()); } }
        d.master = if peak > 0.0 { (8388607.0 * 0.98 / peak).min(1.0) } else { 1.0 };
    } else if root_mode == ROOT_DOWNMIX_I24 {
        // float sources: full scale 1.0 -> 2^23 (exact 24-bit grid), attenuated only if the mix would clip
        d.master = 1.0; let mut peak = 0f64;
        for s in 0..nseg as u64 { let st = s * seg; let cnt = (total - st).min(seg) as usize; let sg = rdr.read_seg(st, cnt, th)?; let (l, r) = d.mix(&sg, st, cnt, sr, th);
            seg_energy(&sg, &mut energy); for v in l.iter().chain(r.iter()) { if v.is_finite() { peak = peak.max(v.abs()); } } }
        d.master = 8388608.0 * if peak > 0.98 { 0.98 / peak } else { 1.0 };
    } }
    // v2.4: root-solved channels (SPEC 9.1). Up to two, ordered so the first never depends on the second.
    let solve: Vec<Solve> = match &dm { Some(d) if o.root_pred && std::env::var_os("UPA_NO_SOLVE").is_none() && frame::STATEFUL.load(std::sync::atomic::Ordering::Relaxed)
        && (is_int || frame::FLOAT_CHAIN.load(std::sync::atomic::Ordering::Relaxed)) && d.dynm.iter().all(|x| x.is_none()) => choose_solve(d, &energy, is_int), _ => vec![] };
    let mut presets = o.presets.clone();
    for (gn, gch) in crate::adm::presets_from_descriptors(&descs) {
        if !presets.iter().any(|(k, _)| k == &gn) { presets.push((gn, gch)); }
    }
    presets.insert(0, ("stereo-root".into(), vec![NONE16])); presets.push(("full".into(), (0..nch as u16).collect()));
    let mut hdr = Header { sample_rate: sr, format, profile: crate::PROFILE_V2, channels: nch as u16, frame_size: fs as u32, frames_per_seg: o.seg_frames,
        total_samples: total, nseg, root_mode, root_a: ra, root_b: rb, solve: solve.clone(), root_pred: o.root_pred && (is_int || root_mode == ROOT_DOWNMIX_I24) && root_mode != ROOT_MONO, branches: branches.clone(), presets, spatial_off: 0, spatial_len: 0 };
    if (is_int || frame::FLOAT_CHAIN.load(std::sync::atomic::Ordering::Relaxed)) && hdr.root_pred && std::env::var_os("UPA_NO_PARTNER").is_none() && nch >= 4 && frame::STATEFUL.load(std::sync::atomic::Ordering::Relaxed) {
        let excl: Vec<u16> = hdr.solve.iter().map(|s| s.channel).collect();
        let l2: Vec<bool> = (0..nch).map(|c| hdr.branches.iter().any(|b| b.kind == BR_CHANNEL && b.channel as usize == c) && !excl.contains(&(c as u16))).collect();
        let rw: Option<Vec<(f64, f64)>> = if !hdr.root_pred { None } else if root_mode == ROOT_PAIR {
            Some((0..nch).map(|c| (if c as u16 == ra { 1.0 } else { 0.0 }, if c as u16 == rb { 1.0 } else { 0.0 })).collect()) }
            else if let Some(d) = &dm { Some(d.stat.clone()) } else { None };
        let two: Option<f64> = match std::env::var("UPA_PARTNER2") { Ok(v) => v.parse().ok(), Err(_) => if o.level == Level::Ultra { Some(0.05) } else { None } };
        let pr = choose_partners(inp, &l2, total, sr, rw.as_deref(), two)?; // partner entries come first: a root-solved channel's signal reads every other channel, partner targets included (SPEC 9.4)
        let mut tab: Vec<Solve> = pr.into_iter().map(|(c, p, q)| { let mut gq = vec![0i32; nch]; gq[p] = 1; if let Some(q) = q { gq[q] = 2; } Solve { channel: c as u16, side: 2, a_q: 0, b_q: 0, gq } }).collect();
        tab.extend(hdr.solve.drain(..)); hdr.solve = tab;
    }
    let solve = hdr.solve.clone();
    if !solve.is_empty() { hdr.profile = crate::PROFILE_V24; }
    let hb = hdr.to_bytes(); let il = hdr.index_len();
    let mut file = File::create(outp)?; file.write_all(&hb)?; file.write_all(&vec![0u8; il])?;
    let mut pos = (hb.len() + il) as u64;
    if let Some(s) = &sp { let sb = s.static_blob(); hdr.spatial_off = pos; hdr.spatial_len = sb.len() as u64; file.write_all(&sb)?; pos += sb.len() as u64; }
    let mut w = BufWriter::with_capacity(1 << 22, file);
    let window = tukey(fs); let mo = o.max_order; let rp = hdr.root_pred;
    let ip = o.int_lms_presets(); let fp = o.float_lms_presets(); let (ip, fp) = (&ip[..], &fp[..]);
    let mut index: Vec<u8> = Vec::with_capacity(il); let mut lms_cnt = [0u64; 9]; let mut br_tot = vec![0u64; branches.len()];
    // v1.1 mode 8: int branches are coded as whole (branch, segment) chains; several segments are batched so that
    // every thread has work (chains are sequential inside, independent across branches and segments).
    let stateful_int = is_int;
    let seg_mem = (seg as usize).saturating_mul(nch + 2).saturating_mul(16).max(1);
    // v2.3.1 round 2: up to 64 segments per batch (memory-capped) so the (segment, branch) chains form one long work queue: better
    // load balance for the uneven max-tier chains than 8-segment batches with a barrier each.
    let kb_target = if seg >= 200_000 { 2 * th } else { 16 * th };
    let kb_cap = if seg >= 200_000 { 256usize << 20 } else { 768usize << 20 };
    let kb_max = if stateful_int { ((kb_target + n_audio - 1) / n_audio.max(1)).clamp(1, 64).min(kb_cap / seg_mem).max(1) } else { 1 };
    let mut s0 = 0u64;
    while s0 < nseg as u64 {
    let kb = (kb_max as u64).min(nseg as u64 - s0);
    let mut batch: Vec<(u64, usize, Seg, RootSig)> = Vec::with_capacity(kb as usize);
    for s in s0..s0 + kb {
        let st = s * seg; let cnt = (total - st).min(seg) as usize;
        let chans = rdr.read_seg(st, cnt, th)?;
        let root = match (&dm, &chans) {
            (Some(d), Seg::I(_)) => { let (l, r) = d.mix(&chans, st, cnt, sr, th); let q = if format == FMT_INT16 { 256.0 } else { 1.0 };
                let cv = |v: Vec<f64>| v.into_iter().map(|x| (((x / q).round() * q) as i64).clamp(-8388608, 8388607)).collect(); RootSig::I(cv(l), cv(r)) }
            (Some(d), Seg::F(_)) if root_mode == ROOT_DOWNMIX_I24 => { let (l, r) = d.mix(&chans, st, cnt, sr, th);
                let q = (1i64 << (24 - o.root_bits.clamp(8, 24))) as f64;
                let cv = |v: Vec<f64>| v.into_iter().map(|x| if x.is_finite() { (((x / q).round() * q) as i64).clamp(-8388608, 8388607) } else { 0 }).collect(); RootSig::I(cv(l), cv(r)) }
            (Some(d), Seg::F(_)) => { let (l, r) = d.mix(&chans, st, cnt, sr, th); let cv = |v: Vec<f64>| v.into_iter().map(|x| (x as f32).to_bits()).collect(); RootSig::F(cv(l), cv(r)) }
            (None, Seg::I(v)) => RootSig::I(v[ra as usize].clone(), v[rb as usize].clone()),
            (None, Seg::F(v)) => RootSig::F(v[ra as usize].clone(), v[rb as usize].clone()),
        };
        batch.push((s, cnt, chans, root));
    }
    let results: Vec<Vec<(Vec<u8>, u64)>> = if stateful_int {
        let bref = &batch; let brs = &branches; let inner = (th / (batch.len() * n_audio).max(1)).max(1);
        let chains = par_map(batch.len() * n_audio, th, |ti| {
            let (si, b) = (ti % bref.len(), ti / bref.len()); let (_, cnt, chans, root) = &bref[si]; let cnt = *cnt; let nfr = (cnt + fs - 1) / fs;
            let fr = |k: usize| (k * fs, (k * fs + fs).min(cnt));
            match (root, chans) {
                (RootSig::I(l, _), Seg::I(_)) if b == 0 && root_mode == ROOT_MONO => {
                    frame::encode_chain(l, None, fs, &window, mo, ip).into_iter().enumerate().map(|(k, f)| { let (a, e) = fr(k); (f, h_i(h_i(H0, &l[a..e]), &l[a..e])) }).collect::<Vec<_>>() }
                (RootSig::I(l, r), Seg::I(v)) => if b == 0 {
                    frame::encode_root_chain_t(l, r, fs, &window, mo, ip, o.stereo_search, true, inner).into_iter().enumerate().map(|(k, f)| { let (a, e) = fr(k); (f, h_i(h_i(H0, &l[a..e]), &r[a..e])) }).collect::<Vec<_>>()
                } else { let c = brs[b].channel as usize; let rt = if rp { Some([&l[..], &r[..]]) } else { None };
                    let sv = solve.iter().position(|s| s.channel as usize == c).map(|q| { let s = &solve[q]; let g = |k: usize| Some(ChRef::I(&v[k][..]));
                        (solve_signal(s, l, r, &g, false), partner_r(s, l.len(), &g)) });
                    let rt = match &sv { Some((s, Some(s2))) => Some([&s[..], &s2[..]]), Some((s, None)) => Some([&s[..], &s[..]]), None => rt };
                    let fv = frame::encode_chain(&v[c], rt, fs, &window, mo, ip); debug_assert_eq!(fv.len(), nfr);
                    fv.into_iter().enumerate().map(|(k, f)| { let (a, e) = fr(k); (f, h_i(H0, &v[c][a..e])) }).collect() },
                _ => unreachable!(),
            }
        });
        let mut per: Vec<Vec<(Vec<u8>, u64)>> = (0..batch.len()).map(|_| Vec::new()).collect();
        for (ti, c) in chains.into_iter().enumerate() { per[ti % batch.len()].extend(c); }
        per
    } else if frame::FLOAT_CHAIN.load(std::sync::atomic::Ordering::Relaxed) { batch.iter().map(|(_, cnt, chans, root)| { let cnt = *cnt;
        let fr = |k: usize| (k * fs, (k * fs + fs).min(cnt));
        let per = par_map(n_audio, th, |b| -> Vec<(Vec<u8>, u64)> { match (root, chans) {
            (RootSig::F(l, _), _) if b == 0 && root_mode == ROOT_MONO => frame::encode_float_chain(l, fs, &window, mo, fp).into_iter().enumerate().map(|(k, f)| { let (a, e) = fr(k); (f, h_f(h_f(H0, &l[a..e]), &l[a..e])) }).collect(),
            (RootSig::I(l, r), _) if b == 0 => frame::encode_root_chain_t(l, r, fs, &window, mo, fp, o.stereo_search, true, 1).into_iter().enumerate().map(|(k, f)| { let (a, e) = fr(k); (f, h_i(h_i(H0, &l[a..e]), &r[a..e])) }).collect(),
            (RootSig::F(l, r), _) if b == 0 => frame::encode_root_float_chain(l, r, fs, &window, mo, fp).into_iter().enumerate().map(|(k, f)| { let (a, e) = fr(k); (f, h_f(h_f(H0, &l[a..e]), &r[a..e])) }).collect(),
            (_, Seg::F(v)) => { let c = branches[b].channel as usize; let rt = match (root, rp) { (RootSig::I(l, r), true) => Some([&l[..], &r[..]]), _ => None };
                let sv = match (root, solve.iter().position(|s| s.channel as usize == c)) { (RootSig::I(l, r), Some(q)) => { let s = &solve[q]; let g = |k: usize| Some(ChRef::F(&v[k][..]));
                    Some((solve_signal(s, l, r, &g, true), partner_r(s, l.len(), &g))) } _ => None };
                let (rt, frac) = match &sv { Some((s, Some(s2))) => (Some([&s[..], &s2[..]]), SOLVE_FRAC_F32), Some((s, None)) => (Some([&s[..], &s[..]]), SOLVE_FRAC_F32), None => (rt, 0) };
                frame::encode_float_chain_rf(&v[c], rt, frac, fs, &window, mo, fp).into_iter().enumerate().map(|(k, f)| { let (a, e) = fr(k); (f, h_f(H0, &v[c][a..e])) }).collect() }
            _ => unreachable!() } });
        per.into_iter().flatten().collect::<Vec<_>>() }).collect()
    } else { batch.iter().map(|(_, cnt, chans, root)| { let cnt = *cnt;
        let nfr = (cnt + fs - 1) / fs;
        let tasks: Vec<(usize, usize)> = (0..n_audio).flat_map(|b| (0..nfr).map(move |fi| (b, fi))).collect();
        par_map(tasks.len(), th, |ti| {
            let (b, fi) = tasks[ti]; let a = fi * fs; let e = (a + fs).min(cnt);
            if b == 0 && root_mode == ROOT_MONO { match root {
                RootSig::I(l, _) => (frame::encode_int_frame(&l[a..e], None, &window, mo), h_i(h_i(H0, &l[a..e]), &l[a..e])),
                RootSig::F(l, _) => (frame::encode_float_frame(&l[a..e], &window, mo), h_f(h_f(H0, &l[a..e]), &l[a..e])) } }
            else if b == 0 { match root {
                RootSig::I(l, r) => (frame::encode_root_int(&l[a..e], &r[a..e], &window, mo), h_i(h_i(H0, &l[a..e]), &r[a..e])),
                RootSig::F(l, r) => (frame::encode_root_float(&l[a..e], &r[a..e], &window, mo), h_f(h_f(H0, &l[a..e]), &r[a..e])) } }
            else { let c = branches[b].channel as usize; match chans {
                Seg::I(v) => { let rt = match (root, rp) { (RootSig::I(l, r), true) => Some([&l[a..e], &r[a..e]]), _ => None };
                    (frame::encode_int_frame(&v[c][a..e], rt, &window, mo), h_i(H0, &v[c][a..e])) }
                Seg::F(v) => (frame::encode_float_frame(&v[c][a..e], &window, mo), h_f(H0, &v[c][a..e])) } }
        }) }).collect() };
    for res in &results { for (f, _) in res { if f.len() > 1 && f[0] == 8 { lms_cnt[((f[1] >> 4) as usize).min(8)] += 1; } } }
    for ((s, cnt, _, _), res) in batch.iter().zip(results) {
        let (s, cnt) = (*s, *cnt); let nfr = (cnt + fs - 1) / fs;
        index.extend(pos.to_le_bytes());
        for b in 0..n_audio {
            let mut blob = Vec::new(); let mut hs = Vec::with_capacity(nfr);
            for fi in 0..nfr { let (fb, h) = &res[b * nfr + fi]; put_uv(&mut blob, fb.len() as u64); blob.extend_from_slice(fb); hs.push(*h); }
            w.write_all(&blob)?; pos += blob.len() as u64; br_tot[b] += blob.len() as u64;
            index.extend((blob.len() as u32).to_le_bytes()); index.extend(fold(&hs).to_le_bytes());
        }
        if let Some(spm) = &sp { for (li, &c) in leaf_chans.iter().enumerate() {
            let mut vals: Vec<&[i64]> = vec![]; let mut h = H0;
            for (si, sd) in spm.series.iter().enumerate() { if sd.channel == c { let (a, b) = spatial::leaf_range(s, seg, sr, spm.md_rate, spm.values[si].len(), nseg as u64); vals.push(&spm.values[si][a..b]); h = h_i(h, &spm.values[si][a..b]); } }
            let blob = spatial::encode_leaf(&vals); w.write_all(&blob)?; pos += blob.len() as u64; br_tot[n_audio + li] += blob.len() as u64;
            index.extend((blob.len() as u32).to_le_bytes()); index.extend(fold(&[h]).to_le_bytes());
        } }
    }
    s0 += kb;
    }
    let mut file = w.into_inner().map_err(|e| UpaError(format!("flush: {}", e)))?;
    file.seek(SeekFrom::Start(0))?; let hb2 = hdr.to_bytes(); if hb2.len() != hb.len() { return err("header size changed"); }
    file.write_all(&hb2)?; file.write_all(&index)?; file.sync_all()?;
    Ok(EncodeStats { bytes: pos, pcm_bytes: total * info.block_align as u64, secs: clock() - t0, total_samples: total, frame_size: fs as u32,
        overhead_bytes: (hb.len() + il) as u64, spatial_static_bytes: hdr.spatial_len,
        branch_bytes: branches.iter().zip(br_tot).map(|(b, t)| (b.name.clone(), t)).collect(), downmix_master_gain: dm.map(|d| d.master).unwrap_or(1.0), lms_preset_frames: lms_cnt })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sel { Root, Ch(u16) }
#[derive(Clone, Debug, PartialEq)]
pub enum Chan { I(Vec<i64>), F(Vec<u32>) }
enum Task { Root(Option<(Chan, Chan)>), Half, Br(Chan) }
/// v1.2.1 split root: per-frame hand-off of a stereo root's substream B, decoded by a helper task concurrently with
/// substream A (the two are independent chains with their own Ctx). The root task takes each frame's B and combines.
struct HalfChain { st: std::sync::Mutex<(Vec<Option<Vec<i64>>>, usize, bool)>, cv: std::sync::Condvar }
impl HalfChain {
    fn new(nfr: usize) -> Self { HalfChain { st: std::sync::Mutex::new(((0..nfr).map(|_| None).collect(), 0, false)), cv: std::sync::Condvar::new() } }
    fn publish(&self, fi: usize, b: Vec<i64>) { let mut g = self.st.lock().unwrap_or_else(|e| e.into_inner()); if fi < g.0.len() { g.0[fi] = Some(b); } g.1 = g.1.max(fi + 1); drop(g); self.cv.notify_all(); }
    fn fail(&self) { let mut g = self.st.lock().unwrap_or_else(|e| e.into_inner()); g.2 = true; drop(g); self.cv.notify_all(); }
    fn take(&self, fi: usize) -> Result<Vec<i64>> {
        let mut g = self.st.lock().unwrap_or_else(|e| e.into_inner());
        if fi >= g.0.len() { return err("root frame index"); }
        while g.1 <= fi && !g.2 { g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner()); }
        match g.0[fi].take() { Some(x) => Ok(x), None => err("root substream failed") }
    }
}
struct HalfFail<'a>(&'a HalfChain, bool);
impl Drop for HalfFail<'_> { fn drop(&mut self) { if !self.1 { self.0.fail(); } } }
/// Frame-by-frame progress of one segment's root chain, shared with the Level 2 chains it predicts.
struct RootProgress { frames: Vec<std::sync::OnceLock<(Vec<i64>, Vec<i64>)>>, st: std::sync::Mutex<(usize, bool)>, cv: std::sync::Condvar }
impl RootProgress {
    fn new(nfr: usize) -> Self { RootProgress { frames: (0..nfr).map(|_| std::sync::OnceLock::new()).collect(), st: std::sync::Mutex::new((0, false)), cv: std::sync::Condvar::new() } }
    fn publish(&self, fi: usize, a: Vec<i64>, b: Vec<i64>) { let _ = self.frames[fi].set((a, b)); let mut g = self.st.lock().unwrap_or_else(|e| e.into_inner()); g.0 = g.0.max(fi + 1); drop(g); self.cv.notify_all(); }
    fn fail(&self) { let mut g = self.st.lock().unwrap_or_else(|e| e.into_inner()); g.1 = true; drop(g); self.cv.notify_all(); }
    fn wait(&self, fi: usize) -> Result<&(Vec<i64>, Vec<i64>)> {
        if let Some(x) = self.frames.get(fi).and_then(|f| f.get()) { return Ok(x); }
        if fi >= self.frames.len() { return err("root frame index"); }
        let mut g = self.st.lock().unwrap_or_else(|e| e.into_inner());
        while g.0 <= fi && !g.1 { g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner()); }
        drop(g); match self.frames[fi].get() { Some(x) => Ok(x), None => err("root chain failed") }
    }
}
struct FailOnDrop<'a>(&'a RootProgress, bool);
impl Drop for FailOnDrop<'_> { fn drop(&mut self) { if !self.1 { self.0.fail(); } } }
#[derive(Debug, Default, Clone)]
pub struct DecodeStats { pub bytes_read: u64, pub reads: u64, pub secs: f64, pub samples: u64, pub spatial_json: Option<String> }
/// Caller-supplied random-access byte source (FFmpeg AVIOContext, VLC stream_t, HTTP Range reader, ...).
/// Only the header, the index and the selected branch byte ranges of the requested segments are ever read.
pub trait ReadAt: Send {
    /// Fill buf with the bytes at absolute offset off (exactly buf.len() bytes).
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> std::io::Result<()>;
}
enum Src { F(File), M(Vec<u8>), Io(Box<dyn ReadAt>), Pkt(Vec<u8>) }
/// Index entry of one segment: (absolute offset of its first branch blob, per-branch (length, checksum)).
pub type SegEntry = (u64, Vec<(u32, u32)>);
pub struct UpaFile { f: Src, pub hdr: Header, pub file_len: u64, pub index: Vec<SegEntry>, pub bytes_read: u64, pub reads: u64, pkt_entry: Option<(usize, SegEntry)>,
    /// Pre-decoded (already checksum-verified) root of one segment, consumed by the next decode_range(); see set_root_hint().
    root_hint: Option<(u32, Chan, Chan)> }
impl UpaFile {
    pub fn open(path: &str) -> Result<UpaFile> {
        let f = File::open(path)?; let file_len = f.metadata()?.len();
        UpaFile::with_src(Src::F(f), file_len)
    }
    /// Open a .upa held in memory (used by the WebAssembly build). Byte accounting still counts only the ranges the decoder touches.
    pub fn from_bytes(buf: Vec<u8>) -> Result<UpaFile> { let n = buf.len() as u64; UpaFile::with_src(Src::M(buf), n) }
    /// Open through a caller-supplied byte source of size file_len (u64::MAX = unknown). Reads only header + index here.
    pub fn from_reader(r: Box<dyn ReadAt>, file_len: u64) -> Result<UpaFile> { UpaFile::with_src(Src::Io(r), file_len) }
    /// Packet-decoder context: only the header bytes are known; segment data arrives later via decode_packet_segment().
    pub fn for_packets(header: &[u8]) -> Result<UpaFile> {
        if header.len() < 12 || &header[0..4] != MAGIC { return err("not a .upa header"); }
        let hl = u32::from_le_bytes(header[8..12].try_into().unwrap()) as usize;
        if hl < 12 || hl > header.len() { return err("bad header length"); }
        let hdr = Header::from_bytes(&header[..hl])?;
        Ok(UpaFile { f: Src::Pkt(vec![]), hdr, file_len: 0, index: vec![], bytes_read: 0, reads: 0, pkt_entry: None, root_hint: None })
    }
    fn with_src(f: Src, file_len: u64) -> Result<UpaFile> {
        let mut u = UpaFile { f, hdr: Header::from_bytes(&[0u8; 0]).unwrap_or_else(|_| dummy_header()), file_len, index: vec![], bytes_read: 0, reads: 0, pkt_entry: None, root_hint: None };
        let h12 = u.read_at(0, 12)?; if &h12[0..4] != MAGIC { return err("not a .upa file"); }
        let hl = u32::from_le_bytes(h12[8..12].try_into().unwrap()) as usize;
        if hl < 12 || hl as u64 > file_len { return err("bad header length"); } let rest = u.read_at(12, hl - 12)?; let mut hb = h12; hb.extend(rest);
        u.hdr = Header::from_bytes(&hb)?;
        if (hl as u64).saturating_add(u.hdr.index_len() as u64) > file_len || hl > 1 << 24 { return err("index past end of file"); }
        let ib = u.read_at(hl as u64, u.hdr.index_len())?; let nb = u.hdr.branches.len(); let mut p = 0;
        for _ in 0..u.hdr.nseg { let off = u64::from_le_bytes(ib[p..p + 8].try_into().unwrap()); p += 8; let mut e = Vec::with_capacity(nb);
            for _ in 0..nb { e.push((u32::from_le_bytes(ib[p..p + 4].try_into().unwrap()), u32::from_le_bytes(ib[p + 4..p + 8].try_into().unwrap()))); p += 8; }
            u.index.push((off, e)); }
        Ok(u)
    }
    fn read_at(&mut self, off: u64, len: usize) -> Result<Vec<u8>> {
        // fuzz fix: never allocate a read buffer for a range a corrupt header/index points past the end of the file
        if self.file_len != u64::MAX && !matches!(self.f, Src::Pkt(_)) && off.checked_add(len as u64).map_or(true, |e| e > self.file_len) { return err("read past end of .upa"); }
        let b = match &mut self.f {
            Src::F(f) => { f.seek(SeekFrom::Start(off))?; let mut b = vec![0u8; len]; f.read_exact(&mut b)?; b }
            Src::M(m) | Src::Pkt(m) => { let a = off as usize; if a.checked_add(len).map_or(true, |e| e > m.len()) { return err("read past end of .upa"); } m[a..a + len].to_vec() }
            Src::Io(r) => {
                if self.file_len != u64::MAX && off.checked_add(len as u64).map_or(true, |e| e > self.file_len) { return err("read past end of .upa"); }
                if len > 1 << 31 { return err("read too large"); }
                let mut b = vec![0u8; len]; r.read_at(off, &mut b).map_err(|e| UpaError(format!("io: {}", e)))?; b } };
        self.bytes_read += len as u64; self.reads += 1; Ok(b)
    }
    /// Stepped starts (v1.2.1): hand the next decode_range() the Level 1 root of segment seg that was already decoded
    /// (e.g. by a root-only decode for instant first audio). The root's bytes are then not read again and its chain is
    /// not re-decoded; the Level 2 chains are predicted from it exactly as before, so output stays bit-identical.
    /// l / r must be the two root channels exactly as a Sel::Root decode of that segment returned them.
    pub fn set_root_hint(&mut self, seg: u32, l: Chan, r: Chan) { self.root_hint = Some((seg, l, r)); }
    pub fn branch_of_channel(&self, c: u16) -> Option<usize> {
        if self.hdr.root_mode == ROOT_PAIR && (c == self.hdr.root_a || c == self.hdr.root_b) { return Some(0); }
        if self.hdr.root_mode == ROOT_MONO { return if c == 0 { Some(0) } else { None }; }
        self.hdr.branches.iter().position(|b| b.kind == BR_CHANNEL && b.channel == c)
    }
    /// Read the static spatial JSON template (present when spatial metadata, channel descriptors, or ADM chunks were stored).
    pub fn spatial_static_json(&mut self) -> Result<Option<String>> {
        if self.hdr.spatial_len == 0 { return Ok(None); }
        let sb = self.read_at(self.hdr.spatial_off, self.hdr.spatial_len as usize)?;
        Ok(Some(spatial::parse_static(&sb)?.template))
    }
    /// Return per-channel descriptors stored in the file (from ADM chna/axml, --channel, or spatial JSON).
    pub fn channel_descriptors(&mut self) -> Result<Vec<crate::adm::ChanDesc>> {
        Ok(self.spatial_static_json()?.map(|s| crate::adm::extract_descriptors(&s)).unwrap_or_default())
    }
    /// Return raw ADM BWF chunks (bext, chna, axml) stored in the file, if any.
    pub fn adm_chunks(&mut self) -> Result<crate::wav::AdmChunks> {
        match self.spatial_static_json()? { Some(s) => crate::adm::extract_adm_chunks(&s), None => Ok(crate::wav::AdmChunks::default()) }
    }
    /// Resolve a comma-separated channel/group/name selector into Sel entries (indices, ranges, root, all, preset:<p>, name:<n>, group or channel names).
    pub fn resolve_channels(&mut self, s: &str) -> Result<Vec<Sel>> {
        let mut v = vec![];
        let push_uniq = |v: &mut Vec<Sel>, item: Sel| { if !v.contains(&item) { v.push(item); } };
        if let Some(p) = s.strip_prefix("preset:") {
            let pr = self.hdr.presets.iter().find(|x| x.0 == p).ok_or_else(|| UpaError(format!("no preset {}", p)))?;
            return Ok(pr.1.iter().map(|&c| if c == NONE16 { Sel::Root } else { Sel::Ch(c) }).collect());
        }
        let descs = self.channel_descriptors().unwrap_or_default();
        for t in s.split(',').filter(|x| !x.is_empty()) {
            if t == "root" { push_uniq(&mut v, Sel::Root); }
            else if t == "all" { for c in 0..self.hdr.channels { push_uniq(&mut v, Sel::Ch(c)); } }
            else if let Some(nm) = t.strip_prefix("name:") {
                let d = descs.iter().find(|x| x.name == nm || x.id == nm).ok_or_else(|| UpaError(format!("no channel named {:?}", nm)))?;
                push_uniq(&mut v, Sel::Ch(d.channel));
            } else if let Some((a, b)) = t.split_once('-') {
                if let (Ok(a), Ok(b)) = (a.parse::<u16>(), b.parse::<u16>()) { for c in a..=b { push_uniq(&mut v, Sel::Ch(c)); } continue; }
                if let Some(pr) = self.hdr.presets.iter().find(|x| x.0 == t) {
                    for &c in &pr.1 { push_uniq(&mut v, if c == NONE16 { Sel::Root } else { Sel::Ch(c) }); }
                } else if let Some(d) = descs.iter().find(|x| x.name == t || x.id == t) {
                    push_uniq(&mut v, Sel::Ch(d.channel));
                } else { return err(format!("bad channel or unknown group/name {:?}", t)); }
            } else if let Ok(c) = t.parse::<u16>() { push_uniq(&mut v, Sel::Ch(c)); }
            else if let Some(pr) = self.hdr.presets.iter().find(|x| x.0 == t || x.0.strip_prefix("preset:") == Some(t)) {
                for &c in &pr.1 { push_uniq(&mut v, if c == NONE16 { Sel::Root } else { Sel::Ch(c) }); }
            } else if let Some(d) = descs.iter().find(|x| x.name == t || x.id == t) {
                push_uniq(&mut v, Sel::Ch(d.channel));
            } else {
                return err(format!("bad channel or unknown group/name {:?} (groups: {})", t, self.hdr.presets.iter().map(|p| p.0.as_str()).collect::<Vec<_>>().join(", ")));
            }
        }
        Ok(v)
    }
    pub fn decode(&mut self, sel: &[Sel], threads: usize, want_spatial: bool, sink: &mut dyn FnMut(u64, &[Chan]) -> Result<()>) -> Result<DecodeStats> {
        let n = self.hdr.nseg; self.decode_range(sel, threads, want_spatial, 0, n, sink)
    }
    /// Decode segments [seg_from, seg_to) only (1 s segments). Spatial leaves for those segments are returned as JSON only when the range is the whole file.
    pub fn decode_range(&mut self, sel: &[Sel], threads: usize, want_spatial: bool, seg_from: u32, seg_to: u32, sink: &mut dyn FnMut(u64, &[Chan]) -> Result<()>) -> Result<DecodeStats> {
        let t0 = clock(); let b0 = self.bytes_read; let r0 = self.reads; let hint = self.root_hint.take();
        let hdr = self.hdr.clone(); let nb = hdr.branches.len(); let seg = hdr.seg_samples(); let fs = hdr.frame_size as usize; let flt = hdr.format == FMT_F32;
        for s in sel { if let Sel::Ch(c) = s { if self.branch_of_channel(*c).is_none() { return err(format!("no such channel {}", c)); } } }
        let mut need = vec![false; nb];
        let any_ch = sel.iter().any(|s| matches!(s, Sel::Ch(_)));
        need[0] = sel.contains(&Sel::Root) || (hdr.root_pred && any_ch);
        for s in sel { if let Sel::Ch(c) = s { need[self.branch_of_channel(*c).unwrap()] = true; } }
        hdr_expand_needs(&hdr, &mut need);
        let mut sst = None; let mut svals: Vec<Vec<i64>> = vec![];
        if want_spatial && hdr.spatial_len > 0 {
            let sb = self.read_at(hdr.spatial_off, hdr.spatial_len as usize)?; let st = spatial::parse_static(&sb)?;
            svals = st.series.iter().map(|_| vec![]).collect(); sst = Some(st);
            for (b, br) in hdr.branches.iter().enumerate() { if br.kind == BR_SPATIAL { need[b] = true; } }
        }
        let mut samples = 0u64;
        let seg_to = seg_to.min(hdr.nseg); let full = seg_from == 0 && seg_to == hdr.nseg;
        // v1.1: frames of a (branch, segment) are decoded in order with a carried mode-8 context; parallelism comes
        // from batching several segments and decoding every branch chain of the batch concurrently.
        // v2.3.1 round 2: float files batch segments too (was 1 segment per batch), so every root and channel chain of up to
        // 8 segments (more on many-core boxes) is one task graph; tasks wait only on their own segment root frame by frame.
        let kbd = threads.max(1).clamp(1, 16);
        let chb: Vec<usize> = (1..nb).filter(|&b| need[b] && hdr.branches[b].kind == BR_CHANNEL).collect();
        let split = |blob: &[u8]| -> Result<Vec<(usize, usize)>> { let mut p = 0; let mut v = vec![]; while p < blob.len() { let l = get_uv(blob, &mut p)? as usize; if p + l > blob.len() { return err("frame overrun"); } v.push((p, l)); p += l; } Ok(v) };
        let boc: Vec<Option<usize>> = (0..hdr.channels).map(|c| self.branch_of_channel(c)).collect();
        let mut assemble = |p: (Vec<SegT>, Vec<Option<(Chan, Chan)>>, Vec<Option<Chan>>)| -> Result<()> { let (segs, roots, mut dec) = p; let nsg = segs.len();
            for (i, (si, st, cnt, _, ent, blobs)) in segs.iter().enumerate() {
            let (s, st, cnt) = (*si, *st, *cnt);
            let root = &roots[i];
            let chans: Vec<Chan> = (0..chb.len()).map(|bi| dec[bi * nsg + i].take().unwrap()).collect();
            if let Some(stt) = &sst { for (b, br) in hdr.branches.iter().enumerate() { if br.kind != BR_SPATIAL { continue; }
                let idx: Vec<usize> = stt.series.iter().enumerate().filter(|(_, d)| d.channel == br.channel).map(|(i, _)| i).collect();
                let lens: Vec<usize> = idx.iter().map(|&i| { let (a, z) = spatial::leaf_range(s as u64, seg, hdr.sample_rate, stt.md_rate, stt.series[i].len as usize, hdr.nseg as u64); z - a }).collect();
                let vals = spatial::decode_leaf(blobs[b].as_ref().unwrap(), &lens)?; let mut h = H0;
                for (k, v) in idx.iter().zip(vals) { h = h_i(h, &v); svals[*k].extend(v); }
                if fold(&[h]) != ent[b].1 { return err(format!("checksum mismatch: segment {} spatial leaf {}", s, b)); } } }
            let clone = |c: &Chan| match c { Chan::I(v) => Chan::I(v.clone()), Chan::F(v) => Chan::F(v.clone()) };
            let mut outs = Vec::new();
            for sl in sel { match sl {
                Sel::Root => { let (l, r) = root.as_ref().unwrap(); let cv = |c: &Chan| match c { Chan::I(v) if flt => Chan::F(v.iter().map(|&x| (x as f32 / 8388608.0).to_bits()).collect()), c => clone(c) }; outs.push(cv(l)); outs.push(cv(r)); }
                Sel::Ch(c) => { let b = boc[*c as usize].unwrap();
                    if b == 0 { let (l, r) = root.as_ref().unwrap(); outs.push(clone(if *c == hdr.root_a { l } else { r })); }
                    else { outs.push(clone(&chans[chb.iter().position(|&x| x == b).unwrap()])); } } } }
            sink(st, &outs)?; samples += cnt as u64;
            }
            Ok(()) };
        let mut pending: Option<(Vec<SegT>, Vec<Option<(Chan, Chan)>>, Vec<Option<Chan>>)> = None;
        let mut s = seg_from.min(seg_to) as usize;
        while s < seg_to as usize {
            let ke = (s + kbd).min(seg_to as usize);
            let mut segs: Vec<(usize, u64, usize, usize, Vec<(u32, u32)>, Vec<Option<Vec<u8>>>)> = Vec::with_capacity(ke - s);
            for si in s..ke {
                let st = si as u64 * seg; let cnt = (hdr.total_samples - st).min(seg) as usize; let nfr = (cnt + fs - 1) / fs;
                let (soff, ent) = match &self.pkt_entry { Some((ps, e)) if *ps == si => e.clone(), Some(_) => return err("segment not in packet"), None => self.index[si].clone() };
                let mut offs = vec![0u64; nb]; let mut o = soff; for b in 0..nb { offs[b] = o; o += ent[b].0 as u64; }
                let mut blobs: Vec<Option<Vec<u8>>> = vec![None; nb];
                let mut b = 0;
                let mut need = need.clone(); if matches!(&hint, Some((hs, _, _)) if *hs as usize == si) { need[0] = false; } // root supplied by set_root_hint()
                while b < nb { if !need[b] { b += 1; continue; } let a = b; while b < nb && need[b] { b += 1; }
                    let len: u64 = (a..b).map(|k| ent[k].0 as u64).sum(); let data = self.read_at(offs[a], len as usize)?;
                    let mut p = 0; for k in a..b { let l = ent[k].0 as usize; blobs[k] = Some(data[p..p + l].to_vec()); p += l; } }
                segs.push((si, st, cnt, nfr, ent, blobs));
            }
            // v2.3.1 round 2: one task graph per batch (all root, helper and channel chains of every segment), decoded on a
            // worker scope while THIS thread assembles + sinks the previous batch (PCM interleave / file write overlap decode).
            let segs_owned = segs;
            let work = || -> Result<(Vec<SegT>, Vec<Option<(Chan, Chan)>>, Vec<Option<Chan>>)> { let segs = segs_owned;
            let segr = &segs; let splitr = &split; let nsg = segs.len(); let chbr = &chb;
            // v1.2.1 multi-threaded segment decode: ONE task list - every segment's root chain first, then every Level 2
            // channel chain. A root-predicted channel chain waits frame-by-frame on its segment's root progress instead of
            // waiting for the whole root, so the root no longer sits serially in front of the Level 2 chains. Tasks are
            // claimed in index order, so root tasks never wait (no deadlock, and threads = 1 / wasm32 runs them in order).
            let use_rt = (!flt || hdr.root_mode == ROOT_DOWNMIX_I24) && need[0];
            let mut hints: Vec<Option<(Chan, Chan)>> = segs.iter().map(|sg| match &hint { Some((hs, l, r)) if *hs as usize == sg.0 => Some((l.clone(), r.clone())), _ => None }).collect();
            let prog: Vec<RootProgress> = (0..nsg).map(|i| { let pg = RootProgress::new(segs[i].3);
                if let Some((Chan::I(l), Chan::I(r))) = &hints[i] { if use_rt { for fi in 0..segs[i].3 { let a = fi * fs; let e = (a + fs).min(segs[i].2); pg.publish(fi, l[a..e].to_vec(), r[a..e].to_vec()); } } }
                pg }).collect();
            // v1.2.1 split root: when a batch has fewer tasks than threads (short files, the tail batch, seeks, one-segment
            // packet decode) a stereo integer root's substream B is decoded by its own helper task (task
            // 2i, claimed just before root task 2i+1), so the two root chains run concurrently. Helpers never wait, root
            // tasks only wait on a lower-index helper, so index-order claiming stays deadlock-free. threads = 1 / wasm32
            // keep the plain sequential root decode (no helper, no hand-off).
            #[cfg(target_arch = "wasm32")] let split_rt = false;
            #[cfg(not(target_arch = "wasm32"))] let split_rt = use_rt && threads > 1 && hdr.root_mode != ROOT_MONO && nsg * (1 + chb.len()) < threads;
            let halves: Vec<HalfChain> = if split_rt { segs.iter().map(|sg| HalfChain::new(sg.3)).collect() } else { vec![] };
            let nr = if split_rt { 2 * nsg } else { nsg };
            let progr = &prog; let hintsr = &hints; let halvesr = &halves;
            let tasks: Vec<Result<Task>> = par_map(nr + nsg * chb.len(), threads, |ti| -> Result<Task> {
                if ti < nr {
                    let (ri, helper) = if split_rt { (ti / 2, ti % 2 == 0) } else { (ti, false) };
                    let (si, _, cnt, nfr, ent, blobs) = &segr[ri]; if !need[0] || hintsr[ri].is_some() { return Ok(if helper { Task::Half } else { Task::Root(None) }); }
                    // failure guards first: any early error must release the tasks waiting on this root / substream
                    let pg = &progr[ri]; let mut guard = FailOnDrop(pg, helper);
                    let mut hg = if helper { Some(HalfFail(&halvesr[ri], false)) } else { None };
                    let blob = blobs[0].as_ref().unwrap(); let fr = splitr(blob)?; if fr.len() != *nfr { return err("root frame count"); }
                    if helper {
                        let hc = &halvesr[ri]; let mut cb = frame::Ctx::default();
                        for fi in 0..*nfr { let d = &blob[fr[fi].0..fr[fi].0 + fr[fi].1]; let n = (cnt - fi * fs).min(fs);
                            let (md, _, fb) = frame::split_root(d)?; if md & 4 != 0 { hc.publish(fi, vec![]); continue; } hc.publish(fi, frame::decode_int_frame_ctx(fb, n, None, &mut cb)?); }
                        if let Some(h) = hg.as_mut() { h.1 = true; } return Ok(Task::Half);
                    }
                    let mut hs = vec![]; let (mut ca, mut cb) = (frame::Ctx::default(), frame::Ctx::default());
                    let (mut l, mut r) = if flt && hdr.root_mode != ROOT_DOWNMIX_I24 { (Chan::F(Vec::with_capacity(*cnt)), Chan::F(Vec::with_capacity(*cnt))) } else { (Chan::I(Vec::with_capacity(*cnt)), Chan::I(Vec::with_capacity(*cnt))) };
                    for fi in 0..*nfr { let d = &blob[fr[fi].0..fr[fi].0 + fr[fi].1]; let n = (cnt - fi * fs).min(fs);
                        if hdr.root_mode == ROOT_MONO { match (&mut l, &mut r) {
                            (Chan::F(l), Chan::F(r)) => { let a = frame::decode_float_frame_ctx(d, n, &mut ca)?; hs.push(h_f(h_f(H0, &a), &a)); l.extend_from_slice(&a); r.extend(a); }
                            (Chan::I(l), Chan::I(r)) => { let a = frame::decode_int_frame_ctx(d, n, None, &mut ca)?; hs.push(h_i(h_i(H0, &a), &a)); l.extend_from_slice(&a); r.extend_from_slice(&a); if use_rt { pg.publish(fi, a.clone(), a); } }
                            _ => unreachable!() } continue; }
                        match (&mut l, &mut r) {
                            (Chan::F(l), Chan::F(r)) => { let (a, b) = frame::decode_root_float_ctx(d, n, &mut ca, &mut cb)?; hs.push(h_f(h_f(H0, &a), &b)); l.extend(a); r.extend(b); }
                            (Chan::I(l), Chan::I(r)) => { let (a, b) = if split_rt { let (mode, fa, fb) = frame::split_root(d)?; let a = frame::decode_int_frame_ctx(fa, n, None, &mut ca)?;
                                let hb = halvesr[ri].take(fi)?; let b = if mode & 4 != 0 { frame::decode_int_frame_ctx(fb, n, Some([&a, &a]), &mut cb)? } else { hb };
                                frame::combine_root(mode, a, b, n)? } else { frame::decode_root_int_ctx(d, n, &mut ca, &mut cb)? }; hs.push(h_i(h_i(H0, &a), &b)); l.extend_from_slice(&a); r.extend_from_slice(&b); if use_rt { pg.publish(fi, a, b); } }
                            _ => unreachable!() } }
                    if fold(&hs) != ent[0].1 { return err(format!("checksum mismatch: segment {} root", si)); }
                    guard.1 = true; return Ok(Task::Root(Some((l, r))));
                }
                let k = ti - nr; let (i, bi) = (k % nsg, k / nsg); let (si, _, cnt, nfr, ent, blobs) = &segr[i]; let b = chbr[bi];
                if hdr.solve.iter().any(|s| s.channel == hdr.branches[b].channel) { return Ok(Task::Br(Chan::I(vec![]))); } // v2.4: solved after the others
                let blob = blobs[b].as_ref().unwrap(); let fr = splitr(blob)?; if fr.len() != *nfr { return err("frame count"); }
                let mut ctx = frame::Ctx::default(); let mut hs = vec![];
                let mut acc = if flt { Chan::F(Vec::with_capacity(*cnt)) } else { Chan::I(Vec::with_capacity(*cnt)) };
                for fi in 0..*nfr { let d = &blob[fr[fi].0..fr[fi].0 + fr[fi].1]; let n = (cnt - fi * fs).min(fs);
                    match &mut acc {
                        Chan::F(v) => { let rf = if use_rt && hdr.root_pred { Some(progr[i].wait(fi)?) } else { None };
                            let rt = rf.and_then(|f| if f.0.len() != n { None } else { Some([&f.0[..], &f.1[..]]) });
                            if use_rt && hdr.root_pred && rt.is_none() { return err("root frame length"); }
                            let x = frame::decode_float_frame_ctx_r(d, n, &mut ctx, rt)?; hs.push(h_f(H0, &x)); v.extend(x); }
                        Chan::I(v) => { let rf = if use_rt { Some(progr[i].wait(fi)?) } else { None };
                            let rt = rf.map(|f| { if f.0.len() != n { None } else { Some([&f.0[..], &f.1[..]]) } }).flatten();
                            if use_rt && rt.is_none() { return err("root frame length"); }
                            let x = frame::decode_int_frame_ctx(d, n, rt, &mut ctx)?; hs.push(h_i(H0, &x)); v.extend(x); } } }
                if fold(&hs) != ent[b].1 { return err(format!("checksum mismatch: segment {} branch {}", si, b)); }
                Ok(Task::Br(acc))
            });
            let mut roots: Vec<Option<(Chan, Chan)>> = Vec::with_capacity(nsg); let mut dec: Vec<Option<Chan>> = Vec::with_capacity(nsg * chb.len());
            for t in tasks { match t? { Task::Root(x) => { let ri = roots.len(); roots.push(if hints[ri].is_some() { hints[ri].take() } else { x }) }, Task::Half => {}, Task::Br(c) => dec.push(Some(c)) } }
            // v2.4: root-solved channels, per segment, in solve-table order (SPEC 9.1)
            let solved: Vec<(usize, usize)> = hdr.solve.iter().enumerate().filter_map(|(q, s)| chbr.iter().position(|&b| hdr.branches[b].channel == s.channel).map(|bi| (q, bi))).collect();
            if !solved.is_empty() {
                let roots_r = &roots; let dec_r = &dec; let solved_r = &solved;
                // v2.4 P3 step 7: decode solved entries in dependency waves, each wave in parallel over (segment, entry). Partner
                // entries (side 2) depend only on their partner; a root-solved entry (side 0/1) on every entry before it. Long-segment
                // files (max: one segment) decoded all partner channels on one thread before.
                let _ = (roots_r, dec_r, solved_r);
                let mut wave = vec![0usize; solved.len()];
                for j in 0..solved.len() { let sv = &hdr.solve[solved[j].0];
                    wave[j] = if sv.side == 2 { let p = sv.gq.iter().position(|&g| g != 0).unwrap_or(0);
                        (0..j).filter(|&q| hdr.solve[solved[q].0].channel as usize == p).map(|q| wave[q] + 1).max().unwrap_or(0) }
                        else { (0..j).map(|q| wave[q] + 1).max().unwrap_or(0) }; }
                let nw = wave.iter().copied().max().unwrap_or(0) + 1;
                for w in 0..nw {
                    let jobs: Vec<(usize, usize)> = (0..nsg).flat_map(|i| (0..solved.len()).filter(|&j| wave[j] == w).map(move |j| (i, j))).collect();
                    let dec_r = &dec;
                    let outs: Vec<Result<Chan>> = par_map(jobs.len(), threads, |x| -> Result<Chan> {
                        let (i, j) = jobs[x]; let (q, bi) = solved[j];
                        let (si, _, cnt, nfr, ent, blobs) = &segr[i];
                        let (rl, rr) = match &roots[i] { Some((Chan::I(l), Chan::I(r))) => (l, r), _ => return err("solved channel needs the integer root") };
                        let sv = &hdr.solve[q]; let b = chbr[bi];
                        let s = { let get = |k: usize| { let bk = boc.get(k).copied().flatten()?; let pk = chbr.iter().position(|&x| x == bk)?; dec_r[pk * nsg + i].as_ref().map(chref) };
                            (solve_signal(sv, rl, rr, &get, flt), partner_r(sv, rl.len(), &get)) };
                        let (s, s2) = s;
                        let blob = blobs[b].as_ref().unwrap(); let fr = splitr(blob)?; if fr.len() != *nfr { return err("frame count"); }
                        let mut ctx = frame::Ctx::default(); let mut hs = vec![];
                        let mut acc = if flt { Chan::F(Vec::with_capacity(*cnt)) } else { Chan::I(Vec::with_capacity(*cnt)) };
                        for fi in 0..*nfr { let d = &blob[fr[fi].0..fr[fi].0 + fr[fi].1]; let n = (cnt - fi * fs).min(fs); let a = fi * fs; if s.len() < a + n { return err("solve length"); } let sl = &s[a..a + n];
                            match &mut acc { Chan::F(v) => { let sr = match &s2 { Some(q) => { if q.len() < a + n { return err("solve length"); } &q[a..a + n] } None => sl };
                                    let x = frame::decode_float_frame_ctx_rf(d, n, &mut ctx, Some([sl, sr]), SOLVE_FRAC_F32)?; hs.push(h_f(H0, &x)); v.extend(x); }
                                Chan::I(v) => { let sr = match &s2 { Some(q) => { if q.len() < a + n { return err("solve length"); } &q[a..a + n] } None => sl };
                                    let x = frame::decode_int_frame_ctx(d, n, Some([sl, sr]), &mut ctx)?; hs.push(h_i(H0, &x)); v.extend(x); } } }
                        if fold(&hs) != ent[b].1 { return err(format!("checksum mismatch: segment {} branch {}", si, b)); }
                        Ok(acc)
                    });
                    for (x, o) in outs.into_iter().enumerate() { let (i, j) = jobs[x]; dec[solved[j].1 * nsg + i] = Some(o?); }
                }
            }
            Ok((segs, roots, dec)) };
            let prev = pending.take();
            let res = overlap(threads, work, || -> Result<()> { if let Some(p) = prev { assemble(p)?; } Ok(()) });
            let (r, a) = res; a?; pending = Some(r?);
            s = ke;
        }
        if let Some(p) = pending.take() { assemble(p)?; }
        drop(assemble);
        let spatial_json = match &sst { Some(st) if full => Some(spatial::rebuild(st, &svals)?), _ => None };
        Ok(DecodeStats { bytes_read: self.bytes_read - b0, reads: self.reads - r0, secs: clock() - t0, samples, spatial_json })
    }
}
impl UpaFile {
    /// Branches a selection needs (selected channel branches, plus the root when selected or used as predictor).
    pub fn needed_branches(&self, sel: &[Sel]) -> Result<Vec<bool>> {
        let nb = self.hdr.branches.len(); let mut need = vec![false; nb];
        let any_ch = sel.iter().any(|s| matches!(s, Sel::Ch(_)));
        need[0] = sel.contains(&Sel::Root) || (self.hdr.root_pred && any_ch);
        for s in sel { if let Sel::Ch(c) = s { match self.branch_of_channel(*c) { Some(b) => need[b] = true, None => return err(format!("no such channel {}", c)) } } }
        hdr_expand_needs(&self.hdr, &mut need);
        Ok(need)
    }
    /// Samples per channel in segment seg.
    pub fn segment_len(&self, seg: u32) -> u64 { let s = self.hdr.seg_samples(); (self.hdr.total_samples.saturating_sub(seg as u64 * s)).min(s) }
    /// Decode one segment from caller-supplied branch blobs (packet decoder). blobs[b] = Some((data, checksum)) for every
    /// branch carried by the packet; every branch the selection needs must be present. Same predictor chain and checksum
    /// verification as decode_range(), so the output is bit-identical.
    pub fn decode_packet_segment(&mut self, seg: u32, sel: &[Sel], blobs: Vec<Option<(Vec<u8>, u32)>>, sink: &mut dyn FnMut(u64, &[Chan]) -> Result<()>) -> Result<DecodeStats> {
        let nb = self.hdr.branches.len(); if blobs.len() != nb { return err("bad branch table"); }
        if seg >= self.hdr.nseg { return err("segment out of range"); }
        let need = self.needed_branches(sel)?;
        for b in 0..nb { if need[b] && blobs[b].is_none() { return err(format!("packet is missing branch {}", b)); } }
        let mut data = Vec::new(); let mut ent = vec![(0u32, 0u32); nb];
        for (b, x) in blobs.into_iter().enumerate() { if let Some((d, ck)) = x { if d.len() > u32::MAX as usize { return err("branch too large"); } ent[b] = (d.len() as u32, ck); data.extend_from_slice(&d); } }
        self.f = Src::Pkt(data); self.pkt_entry = Some((seg as usize, (0, ent)));
        let r = self.decode_range(sel, crate::par::threads_default(), false, seg, seg + 1, sink);
        self.f = Src::Pkt(vec![]); self.pkt_entry = None; r
    }
}
/// Decode a selection of an already-open file to a WAV file (or raw PCM when raw=true).
pub fn decode_upafile_to_file(u: &mut UpaFile, out: &str, sel: &[Sel], raw: bool, threads: usize) -> Result<DecodeStats> {
    let nout: usize = sel.iter().map(|s| if *s == Sel::Root { 2 } else { 1 }).sum();
    let mut w: Box<dyn Write> = if out == "-" { Box::new(BufWriter::with_capacity(1 << 22, std::io::stdout())) } else { Box::new(BufWriter::with_capacity(1 << 22, File::create(out)?)) };
    let b16 = u.hdr.format == FMT_INT16;
    let is_all = sel.len() == u.hdr.channels as usize && sel.iter().enumerate().all(|(i, s)| *s == Sel::Ch(i as u16));
    let adm = if !raw && is_all { u.adm_chunks().unwrap_or_default() } else { wav::AdmChunks::default() };
    if !raw { let f = u.hdr.format == FMT_F32; wav::write_header_adm(&mut *w, nout as u16, u.hdr.sample_rate, f, u.hdr.source_bits(), u.hdr.total_samples, &adm)?; }
    let mut buf = Vec::new();
    let st = u.decode(sel, threads, false, &mut |_, chs| { buf.clear(); if b16 { interleave16(chs, &mut buf) } else { interleave(chs, &mut buf) }; w.write_all(&buf)?; Ok(()) })?;
    if !raw && !adm.is_empty() { wav::write_trailing_adm(&mut *w, nout as u16, u.hdr.source_bits(), u.hdr.total_samples, &adm)?; }
    w.flush()?; Ok(st)
}
fn dummy_header() -> Header { Header { sample_rate: 0, format: 0, profile: 1, channels: 0, frame_size: 1, frames_per_seg: 1, total_samples: 0, nseg: 0, root_mode: 0, root_a: 0, root_b: 0, root_pred: false, solve: vec![], branches: vec![], presets: vec![], spatial_off: 0, spatial_len: 0 } }

/// Interleave decoded channels to little-endian PCM bytes (24-bit int or 32-bit float).
pub fn interleave(chs: &[Chan], out: &mut Vec<u8>) {
    if chs.is_empty() { return; }
    let n = match &chs[0] { Chan::I(v) => v.len(), Chan::F(v) => v.len() };
    let nc = chs.len();
    // v1.2 decode speed: write each channel with a fixed stride into a pre-sized buffer (no per-sample match / push)
    let bps = match &chs[0] { Chan::I(_) => 3, Chan::F(_) => 4 }; let base = out.len(); out.resize(base + n * nc * bps, 0);
    let o = &mut out[base..];
    // v2.4 P3 step 6: time tiles of 256 samples so every channel pass writes into a cache-resident block (a segment's output is
    // several MB; one full pass per channel missed the cache every time). Same bytes.
    const TB: usize = 256;
    for t0 in (0..n).step_by(TB) { let t1 = (t0 + TB).min(n);
        for (ci, c) in chs.iter().enumerate() { match c {
            Chan::I(v) => for t in t0..t1 { let p = (t * nc + ci) * bps; let b = (v[t] as i32).to_le_bytes(); o[p] = b[0]; o[p + 1] = b[1]; o[p + 2] = b[2]; },
            Chan::F(v) => for t in t0..t1 { let p = (t * nc + ci) * bps; o[p..p + 4].copy_from_slice(&v[t].to_le_bytes()); } } } }
}
/// v1.2: interleave FMT_INT16 channels (24-bit-scale samples) to 16-bit little-endian PCM.
pub fn interleave16(chs: &[Chan], out: &mut Vec<u8>) {
    if chs.is_empty() { return; }
    let n = match &chs[0] { Chan::I(v) => v.len(), Chan::F(v) => v.len() }; let nc = chs.len();
    let base = out.len(); out.resize(base + n * nc * 2, 0); let o = &mut out[base..];
    for t0 in (0..n).step_by(256) { let t1 = (t0 + 256).min(n);
        for (ci, c) in chs.iter().enumerate() { if let Chan::I(v) = c { for t in t0..t1 { let p = (t * nc + ci) * 2; o[p..p + 2].copy_from_slice(&((v[t] >> 8) as i16).to_le_bytes()); } } } }
}
/// Decode a selection to a WAV file (or raw PCM when raw=true). Returns decode stats.
pub fn decode_to_file(upa: &str, out: &str, sel: &[Sel], raw: bool, threads: usize) -> Result<DecodeStats> {
    let mut u = UpaFile::open(upa)?;
    decode_upafile_to_file(&mut u, out, sel, raw, threads)
}

/// v2.3.1: float files with a downmix root carry it as an int24 chain (ROOT_DOWNMIX_I24); UPA_F32_DOWNMIX=1 restores the f32 root.
pub static I24_ROOT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

type SegT = (usize, u64, usize, usize, Vec<(u32, u32)>, Vec<Option<Vec<u8>>>);
/// Run work (a batch decode) concurrently with other (assembling/sinking the previous batch). wasm32 and threads = 1
/// run them in order on the calling thread.
fn overlap<A: Send, W: FnOnce() -> A + Send, O: FnOnce() -> Result<()>>(threads: usize, work: W, other: O) -> (A, Result<()>) {
    #[cfg(target_arch = "wasm32")] { let _ = threads; let b = other(); return (work(), b); }
    #[cfg(not(target_arch = "wasm32"))] {
        if threads <= 1 { let b = other(); return (work(), b); }
        std::thread::scope(|sc| { let h = sc.spawn(work); let b = other(); (h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)), b) })
    }
}

/// Stereo pairings (bit m = root mode m) the fast level adds to its probed mode under JX.
pub const FAST_JX_PAIRS: u8 = 0xC;
