//! # underpressure-sdk
//!
//! Idiomatic, streaming SDK for Under Pressure (.upa) - a lossless 3-level tree audio codec
//! (Level 1 stereo root -> Level 2 master channels -> Level 3 spatial leaves).
//!
//! * [`UpaStream`] opens any [`RangeSource`] (file, memory, HTTP Range client), reads the header and the
//!   front-loaded byte-offset index once, and then decodes **one 1-second segment at a time**, fetching
//!   **only the byte ranges of the branches you selected** ([`Selection::Root`] reads ~18–31% of a file, depending on channel count and inter-channel correlation).
//! * [`spatial::Scene`] parses the Level 3 object metadata (azimuth / elevation / distance / gain series).
//! * [`rt::SpscRing`] is a wait-free single-producer/single-consumer f32 ring for audio callbacks and
//!   [`rt::Player`] runs decoding on a background thread so the audio thread never allocates or blocks.
//!
//! Decoding is done by `libunderpressure` itself (every segment checksum is verified); the SDK only plans the
//! byte ranges and hands the codec a minimal in-memory container holding exactly the requested branches.
pub mod io;
pub mod rt;
pub mod spatial;

pub use io::{FileSource, FnSource, MemSource, RangeSource};
pub use underpressure as codec;
pub use underpressure::{Result, UpaError as Error};
use underpressure::{Chan, Header, Sel, UpaFile, BR_CHANNEL, BR_ROOT, BR_SPATIAL, FMT_F32, ROOT_PAIR};

fn err<T>(m: impl Into<String>) -> Result<T> { Err(Error(m.into())) }

/// What to decode. Output channel order follows the selection; `Root` emits two channels (L, R).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    /// Level 1 stereo root only (phones, car stereos, previews; the cheapest branch).
    Root,
    /// Every master channel, in channel order.
    All,
    /// Specific master channels.
    Channels(Vec<u16>),
    /// Low-level list in C ABI form: -1 = Level 1 stereo root (2 outputs), otherwise a master channel.
    Raw(Vec<i32>),
    /// A named preset stored in the file header (e.g. "bed", "objects", "stereo-root").
    Preset(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchKind { Root, Channel, Spatial }

#[derive(Clone, Debug)]
pub struct BranchInfo { pub level: u8, pub kind: BranchKind, pub channel: Option<u16>, pub name: String, pub bytes: u64 }

/// Stream-level facts, all read from the header + index (no audio decoded).
#[derive(Clone, Debug)]
pub struct Info {
    pub sample_rate: u32, pub channels: u16, pub float: bool, pub bits_per_sample: u16,
    pub total_samples: u64, pub segments: u32, pub segment_samples: u32, pub frame_size: u32,
    pub file_size: u64, pub header_index_bytes: u64, pub spatial: bool,
    /// Some((a, b)) when the Level 1 root is a master channel pair, None for a stereo downmix root.
    pub root_pair: Option<(u16, u16)>,
    pub branches: Vec<BranchInfo>,
    /// Presets in C ABI form (-1 = stereo root).
    pub presets: Vec<(String, Vec<i32>)>,
}
impl Info {
    pub fn duration_secs(&self) -> f64 { self.total_samples as f64 / self.sample_rate as f64 }
    /// (segment, sample offset inside it) for an absolute sample position - seeking is just choosing a segment.
    pub fn locate(&self, sample: u64) -> (u32, u32) { let s = self.segment_samples as u64; ((sample / s) as u32, (sample % s) as u32) }
}

/// One decoded channel.
#[derive(Clone, Debug)]
pub enum Plane { I24(Vec<i32>), F32(Vec<f32>) }
impl Plane {
    pub fn len(&self) -> usize { match self { Plane::I24(v) => v.len(), Plane::F32(v) => v.len() } }
    pub fn is_empty(&self) -> bool { self.len() == 0 }
    /// Sample t as f32 (int24 scaled by 1/2^23, exactly representable).
    #[inline] pub fn f32_at(&self, t: usize) -> f32 { match self { Plane::I24(v) => v[t] as f32 * (1.0 / 8_388_608.0), Plane::F32(v) => v[t] } }
}

/// One decoded 1-second segment (the last may be shorter).
#[derive(Clone, Debug)]
pub struct Segment { pub index: u32, pub start_sample: u64, pub samples: usize, pub planes: Vec<Plane> }
impl Segment {
    pub fn channels(&self) -> usize { self.planes.len() }
    /// Interleaved f32 appended to `out`.
    pub fn interleave_f32(&self, out: &mut Vec<f32>) {
        out.reserve(self.samples * self.planes.len());
        for t in 0..self.samples { for p in &self.planes { out.push(p.f32_at(t)); } }
    }
    /// Interleaved little-endian bytes exactly as in a WAV data chunk (3 bytes int24 / 4 bytes float32).
    pub fn interleave_le(&self, out: &mut Vec<u8>) {
        for t in 0..self.samples { for p in &self.planes { match p {
            Plane::I24(v) => out.extend_from_slice(&v[t].to_le_bytes()[..3]),
            Plane::F32(v) => out.extend_from_slice(&v[t].to_le_bytes()) } } }
    }
}

/// A streaming .upa reader over any [`RangeSource`].
pub struct UpaStream<S: RangeSource> {
    src: S, hdr: Header, header_len: u64, index: Vec<(u64, Vec<(u32, u32)>)>,
    bytes_read: u64, reads: u64, threads: usize,
    /// Last Level 1 root decoded (segment, L, R): reused by the next full decode of that segment (stepped starts).
    root_cache: Option<(u32, Chan, Chan)>,
}

impl UpaStream<FileSource> {
    pub fn open(path: impl AsRef<std::path::Path>) -> Result<Self> { UpaStream::new(FileSource::open(path)?) }
}

impl<S: RangeSource> UpaStream<S> {
    /// Reads the header and the tree index (two small range reads).
    pub fn new(src: S) -> Result<Self> {
        let size = src.size();
        let mut s = UpaStream { src, hdr: Header::from_bytes(&[]).unwrap_or_else(|_| placeholder()), header_len: 0, index: vec![], bytes_read: 0, reads: 0, threads: underpressure::par::threads_default(), root_cache: None };
        let h12 = s.rd(0, 12)?; if &h12[0..4] != underpressure::MAGIC { return err("not a .upa file"); }
        let hl = u32::from_le_bytes(h12[8..12].try_into().unwrap()) as u64;
        if hl < 12 || hl > size || hl > 1 << 24 { return err("bad header length"); }
        let mut hb = h12; hb.extend(s.rd(12, (hl - 12) as usize)?);
        s.hdr = Header::from_bytes(&hb)?; s.header_len = hl;
        let il = s.hdr.index_len() as u64; if hl + il > size { return err("index past end of file"); }
        let ib = s.rd(hl, il as usize)?; let nb = s.hdr.branches.len(); let mut p = 0usize;
        let u32at = |b: &[u8], p: usize| u32::from_le_bytes(b[p..p + 4].try_into().unwrap());
        for _ in 0..s.hdr.nseg {
            let off = u64::from_le_bytes(ib[p..p + 8].try_into().unwrap()); p += 8;
            let mut e = Vec::with_capacity(nb); let mut tot = 0u64;
            for _ in 0..nb { let l = u32at(&ib, p); e.push((l, u32at(&ib, p + 4))); tot += l as u64; p += 8; }
            if off.checked_add(tot).map_or(true, |x| x > size) { return err("segment past end of file"); }
            s.index.push((off, e));
        }
        Ok(s)
    }
    fn rd(&mut self, off: u64, len: usize) -> Result<Vec<u8>> {
        let mut b = vec![0u8; len];
        self.src.read_at(off, &mut b).map_err(|e| Error(format!("read {}+{}: {}", off, len, e)))?;
        self.bytes_read += len as u64; self.reads += 1; Ok(b)
    }
    /// Worker threads the codec may use inside one segment. Default (and n = 0): all cores
    /// (std::thread::available_parallelism); always 1 on wasm32. Level 2 channel chains of a segment decode in parallel,
    /// pipelined frame-by-frame behind the Level 1 root that predicts them.
    pub fn set_threads(&mut self, n: usize) { self.threads = if n == 0 { underpressure::par::threads_default() } else { n }; }
    pub fn threads(&self) -> usize { self.threads }
    pub fn header(&self) -> &Header { &self.hdr }
    /// Total bytes fetched from the source so far (header + index + every range).
    pub fn bytes_read(&self) -> u64 { self.bytes_read }
    pub fn reads(&self) -> u64 { self.reads }
    pub fn source_mut(&mut self) -> &mut S { &mut self.src }

    pub fn info(&self) -> Info {
        let h = &self.hdr;
        let mut bytes = vec![0u64; h.branches.len()];
        for (_, e) in &self.index { for (b, (l, _)) in e.iter().enumerate() { bytes[b] += *l as u64; } }
        Info {
            sample_rate: h.sample_rate, channels: h.channels, float: h.format == FMT_F32, bits_per_sample: h.source_bits(),
            total_samples: h.total_samples, segments: h.nseg, segment_samples: h.seg_samples() as u32, frame_size: h.frame_size,
            file_size: self.src.size(), header_index_bytes: self.header_len + h.index_len() as u64, spatial: h.spatial_len > 0,
            root_pair: if h.root_mode == ROOT_PAIR { Some((h.root_a, h.root_b)) } else { None },
            branches: h.branches.iter().zip(bytes).map(|(b, n)| BranchInfo { level: b.level,
                kind: match b.kind { BR_ROOT => BranchKind::Root, BR_CHANNEL => BranchKind::Channel, _ => BranchKind::Spatial },
                channel: if b.kind == BR_ROOT { None } else { Some(b.channel) }, name: b.name.clone(), bytes: n }).collect(),
            presets: h.presets.iter().map(|(n, l)| (n.clone(), l.iter().map(|&c| if c == 0xFFFF { -1 } else { c as i32 }).collect())).collect(),
        }
    }

    fn resolve(&self, sel: &Selection) -> Result<Vec<Sel>> {
        let raw = |v: &[i32]| -> Vec<Sel> { v.iter().map(|&c| if c < 0 { Sel::Root } else { Sel::Ch(c as u16) }).collect() };
        let v = match sel {
            Selection::Root => vec![Sel::Root],
            Selection::All => (0..self.hdr.channels).map(Sel::Ch).collect(),
            Selection::Channels(c) => c.iter().map(|&c| Sel::Ch(c)).collect(),
            Selection::Raw(c) => raw(c),
            Selection::Preset(n) => match self.hdr.presets.iter().find(|(p, _)| p == n) {
                Some((_, l)) => l.iter().map(|&c| if c == 0xFFFF { Sel::Root } else { Sel::Ch(c) }).collect(),
                None => return err(format!("no preset named {:?}", n)) },
        };
        if v.is_empty() { return err("empty selection"); }
        for s in &v { if let Sel::Ch(c) = s { if self.branch_of_channel(*c).is_none() { return err(format!("no such channel {}", c)); } } }
        Ok(v)
    }
    /// Number of output channels a selection produces (Root counts 2).
    pub fn output_channels(&self, sel: &Selection) -> Result<usize> { Ok(self.resolve(sel)?.iter().map(|s| if *s == Sel::Root { 2 } else { 1 }).sum()) }
    fn branch_of_channel(&self, c: u16) -> Option<usize> {
        let h = &self.hdr;
        if h.root_mode == ROOT_PAIR && (c == h.root_a || c == h.root_b) { return Some(0); }
        if h.root_mode == underpressure::ROOT_MONO { return if c == 0 { Some(0) } else { None }; }
        h.branches.iter().position(|b| b.kind == BR_CHANNEL && b.channel == c)
    }
    fn needed(&self, sel: &[Sel]) -> Vec<bool> {
        let mut need = vec![false; self.hdr.branches.len()];
        let any_ch = sel.iter().any(|s| matches!(s, Sel::Ch(_)));
        need[0] = sel.contains(&Sel::Root) || (self.hdr.root_pred && any_ch); // the root predicts the channels in int24 files
        for s in sel { if let Sel::Ch(c) = s { need[self.branch_of_channel(*c).unwrap()] = true; } }
        need
    }
    /// The coalesced absolute byte ranges `[start, end)` a segment decode will fetch (use it to plan HTTP Range requests).
    pub fn segment_ranges(&self, seg: u32, sel: &Selection) -> Result<Vec<(u64, u64)>> {
        let need = self.needed(&self.resolve(sel)?);
        Ok(self.ranges(seg, &need))
    }
    fn ranges(&self, seg: u32, need: &[bool]) -> Vec<(u64, u64)> {
        let (soff, ent) = &self.index[seg as usize]; let mut out: Vec<(u64, u64)> = vec![]; let mut o = *soff;
        for (b, (l, _)) in ent.iter().enumerate() {
            let l = *l as u64;
            if need[b] && l > 0 { match out.last_mut() { Some(last) if last.1 == o => last.1 = o + l, _ => out.push((o, o + l)) } }
            o += l;
        }
        out
    }

    /// Decode one 1-second segment of a selection. Only that segment's selected branch bytes are read.
    ///
    /// When the selection includes the root, the decoded root is cached; a following decode of the same segment that
    /// needs the root (e.g. Selection::All, which is root-predicted) reuses it: the root bytes are not fetched again
    /// and the root chain is not re-decoded. Output is bit-identical either way.
    pub fn decode_segment(&mut self, seg: u32, sel: &Selection) -> Result<Segment> {
        if seg >= self.hdr.nseg { return err(format!("segment {} out of range (0..{})", seg, self.hdr.nseg)); }
        let sels = self.resolve(sel)?; let mut need = self.needed(&sels);
        let segsz = self.hdr.seg_samples(); let start = seg as u64 * segsz; let cnt = (self.hdr.total_samples - start).min(segsz);
        let hint = match &self.root_cache { Some((s, l, r)) if *s == seg && need[0] => Some((l.clone(), r.clone())), _ => None };
        // Minimal single-segment container: header (nseg = 1) + index (unselected branches have length 0) + selected blobs.
        let nb = self.hdr.branches.len();
        let mut h = self.hdr.clone(); h.nseg = 1; h.total_samples = cnt; h.spatial_off = 0; h.spatial_len = 0;
        let mut file = h.to_bytes(); let data_off = (file.len() + 8 + 8 * nb) as u64;
        file.extend(data_off.to_le_bytes());
        let ent = self.index[seg as usize].1.clone();
        if hint.is_some() { need[0] = false; } // root supplied from the cache: not fetched again
        for b in 0..nb { file.extend((if need[b] { ent[b].0 } else { 0 }).to_le_bytes()); file.extend(ent[b].1.to_le_bytes()); }
        for (a, z) in self.ranges(seg, &need) { let d = self.rd(a, (z - a) as usize)?; file.extend(d); }
        let mut u = UpaFile::from_bytes(file)?;
        if let Some((l, r)) = hint { u.set_root_hint(0, l, r); }
        let mut planes = Vec::new(); let mut root: Option<(Chan, Chan)> = None;
        let root_at = sels.iter().position(|s| *s == Sel::Root).map(|p| sels[..p].iter().map(|s| if *s == Sel::Root { 2 } else { 1 }).sum::<usize>());
        u.decode(&sels, self.threads, false, &mut |_, chs| {
            if let Some(i) = root_at { root = Some((chs[i].clone(), chs[i + 1].clone())); }
            planes = chs.iter().map(|c| match c { Chan::I(v) => Plane::I24(v.iter().map(|&x| x as i32).collect()), Chan::F(v) => Plane::F32(v.iter().map(|&x| f32::from_bits(x)).collect()) }).collect();
            Ok(())
        })?;
        if let Some((l, r)) = root { self.root_cache = Some((seg, l, r)); }
        Ok(Segment { index: seg, start_sample: start, samples: cnt as usize, planes })
    }

    /// Tree-level stepped start: decode the Level 1 stereo root of seg first (the cheapest branch, ~18-31% of the
    /// bytes), hand it to on_root so playback can start immediately at the native sample rate, then decode the full
    /// selection (Level 2 chains in parallel, predicted from the already-decoded root, which is not fetched or decoded
    /// again) and return it. The returned segment is bit-identical to decode_segment(seg, sel).
    pub fn decode_segment_root_first(&mut self, seg: u32, sel: &Selection, on_root: impl FnOnce(&Segment)) -> Result<Segment> {
        let root = self.decode_segment(seg, &Selection::Root)?;
        on_root(&root);
        if *sel == Selection::Root { return Ok(root); }
        self.decode_segment(seg, sel)
    }
    /// Forget the cached root (frees ~2 x segment_samples x 8 bytes).
    pub fn clear_root_cache(&mut self) { self.root_cache = None; }

    /// Iterate every segment of a selection in order.
    pub fn segments<'a>(&'a mut self, sel: &'a Selection) -> impl Iterator<Item = Result<Segment>> + 'a {
        let n = self.hdr.nseg; (0..n).map(move |s| self.decode_segment(s, sel))
    }

    /// Rebuild the original spatial JSON byte-for-byte from the Level 3 leaves (reads only the spatial static blob +
    /// the spatial leaf ranges, a few KB). None when the file has no spatial metadata.
    pub fn spatial_json(&mut self) -> Result<Option<String>> {
        if self.hdr.spatial_len == 0 { return Ok(None); }
        let nb = self.hdr.branches.len();
        let need: Vec<bool> = self.hdr.branches.iter().map(|b| b.kind == BR_SPATIAL).collect();
        let mut h = self.hdr.clone();
        let static_blob = self.rd(self.hdr.spatial_off, self.hdr.spatial_len as usize)?;
        let hb_len = h.to_bytes().len() as u64; let il = h.index_len() as u64;
        h.spatial_off = hb_len + il; let mut file = h.to_bytes();
        let mut data_off = h.spatial_off + h.spatial_len; let mut blobs = Vec::new();
        for s in 0..self.hdr.nseg {
            file.extend(data_off.to_le_bytes()); let ent = self.index[s as usize].1.clone();
            for b in 0..nb { let l = if need[b] { ent[b].0 } else { 0 }; file.extend(l.to_le_bytes()); file.extend(ent[b].1.to_le_bytes()); data_off += l as u64; }
            for (a, z) in self.ranges(s, &need) { blobs.extend(self.rd(a, (z - a) as usize)?); }
        }
        file.extend(static_blob); file.extend(blobs);
        let mut u = UpaFile::from_bytes(file)?;
        let st = u.decode(&[], 1, true, &mut |_, _| Ok(()))?;
        Ok(st.spatial_json)
    }
    /// Parsed Level 3 scene (bed + objects with their automation series).
    pub fn spatial_scene(&mut self) -> Result<Option<spatial::Scene>> {
        match self.spatial_json()? { Some(j) => Ok(Some(spatial::Scene::parse(&j)?)), None => Ok(None) }
    }
}

fn placeholder() -> Header {
    Header { sample_rate: 0, format: 0, profile: 1, channels: 0, frame_size: 1, frames_per_seg: 1, total_samples: 0, nseg: 0, root_mode: 0,
        root_a: 0, root_b: 0, root_pred: false, solve: vec![], branches: vec![], presets: vec![], spatial_off: 0, spatial_len: 0 }
}
