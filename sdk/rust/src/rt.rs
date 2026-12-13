//! Real-time helpers: a wait-free SPSC f32 ring and a background-decoding [`Player`].
//! The audio thread only calls [`Player::render`] / [`SpscRing::pop`]: no locks, no allocation, no syscalls.
use crate::{RangeSource, Result, Selection, UpaStream};
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::Arc;

/// Single-producer / single-consumer ring of f32 samples. Indices are monotonically increasing u64 counters.
pub struct SpscRing { buf: Box<[UnsafeCell<f32>]>, mask: u64, head: AtomicU64, tail: AtomicU64 }
unsafe impl Sync for SpscRing {}
unsafe impl Send for SpscRing {}
impl SpscRing {
    /// Capacity is rounded up to a power of two.
    pub fn new(capacity: usize) -> Self {
        let n = capacity.next_power_of_two().max(2);
        SpscRing { buf: (0..n).map(|_| UnsafeCell::new(0.0)).collect(), mask: n as u64 - 1, head: AtomicU64::new(0), tail: AtomicU64::new(0) }
    }
    pub fn capacity(&self) -> usize { self.buf.len() }
    pub fn available(&self) -> usize { (self.head.load(Acquire) - self.tail.load(Acquire)) as usize }
    pub fn free(&self) -> usize { self.capacity() - self.available() }
    pub fn write_index(&self) -> u64 { self.head.load(Acquire) }
    /// Producer: push as many samples as fit, return how many were pushed.
    pub fn push(&self, data: &[f32]) -> usize {
        let h = self.head.load(Relaxed); let t = self.tail.load(Acquire);
        let n = data.len().min(self.capacity() - (h - t) as usize);
        for (i, &x) in data[..n].iter().enumerate() { unsafe { *self.buf[((h + i as u64) & self.mask) as usize].get() = x; } }
        self.head.store(h + n as u64, Release); n
    }
    /// Consumer: pop up to out.len() samples, return how many.
    pub fn pop(&self, out: &mut [f32]) -> usize {
        let t = self.tail.load(Relaxed); let h = self.head.load(Acquire);
        let n = out.len().min((h - t) as usize);
        for (i, o) in out[..n].iter_mut().enumerate() { *o = unsafe { *self.buf[((t + i as u64) & self.mask) as usize].get() }; }
        self.tail.store(t + n as u64, Release); n
    }
    /// Consumer: drop everything written before absolute write index `idx`.
    pub fn skip_to(&self, idx: u64) { let t = self.tail.load(Relaxed); if idx > t { self.tail.store(idx.min(self.head.load(Acquire)), Release); } }
}

struct Shared { ring: SpscRing, stop: AtomicBool, seek_gen: AtomicU64, seek_to: AtomicU64, ack_gen: AtomicU64, flush_at: AtomicU64, underruns: AtomicU64, eof: AtomicBool }

/// Background decoder feeding an [`SpscRing`] with interleaved f32 for one selection.
pub struct Player { sh: Arc<Shared>, th: Option<std::thread::JoinHandle<()>>, pub channels: usize, pub sample_rate: u32, local_gen: u64 }

impl Player {
    /// `buffer_frames` of interleaved audio are kept decoded ahead (>= 2 segments recommended, e.g. 2 * sample_rate).
    pub fn spawn<S: RangeSource + Send + 'static>(mut stream: UpaStream<S>, sel: Selection, buffer_frames: usize) -> Result<Player> {
        let info = stream.info(); let sample_rate = info.sample_rate; let channels = stream.output_channels(&sel)?;
        let sh = Arc::new(Shared { ring: SpscRing::new(buffer_frames * channels), stop: AtomicBool::new(false), seek_gen: AtomicU64::new(0),
            seek_to: AtomicU64::new(0), ack_gen: AtomicU64::new(0), flush_at: AtomicU64::new(0), underruns: AtomicU64::new(0), eof: AtomicBool::new(false) });
        let s2 = sh.clone();
        let th = std::thread::Builder::new().name("upa-decode".into()).spawn(move || {
            let mut gen = 0u64; let mut pos = 0u64; let mut pending: Vec<f32> = Vec::new(); let mut off = 0usize;
            while !s2.stop.load(Acquire) {
                let g = s2.seek_gen.load(Acquire);
                if g != gen { gen = g; pos = s2.seek_to.load(Acquire).min(info.total_samples); pending.clear(); off = 0; s2.eof.store(false, Release);
                    s2.flush_at.store(s2.ring.write_index(), Release); s2.ack_gen.store(g, Release); }
                if off == pending.len() {
                    if pos >= info.total_samples { s2.eof.store(true, Release); std::thread::sleep(std::time::Duration::from_millis(2)); continue; }
                    let (seg, inner) = info.locate(pos);
                    let sg = match stream.decode_segment(seg, &sel) { Ok(s) => s, Err(_) => { s2.eof.store(true, Release); std::thread::sleep(std::time::Duration::from_millis(5)); continue; } };
                    pending.clear(); sg.interleave_f32(&mut pending); off = inner as usize * channels;
                    pos = sg.start_sample + sg.samples as u64; continue;
                }
                let n = s2.ring.push(&pending[off..]); off += n;
                if n == 0 { std::thread::sleep(std::time::Duration::from_millis(1)); }
            }
        }).map_err(|e| crate::Error(e.to_string()))?;
        Ok(Player { sh, th: Some(th), channels, sample_rate, local_gen: 0 })
    }
    /// Request a sample-accurate seek (wait-free).
    pub fn seek(&mut self, sample: u64) { self.sh.seek_to.store(sample, Release); self.local_gen += 1; self.sh.seek_gen.store(self.local_gen, Release); }
    /// Audio callback: fill interleaved `out`; returns frames that came from the file (rest is silence).
    /// Wait-free and allocation-free.
    pub fn render(&mut self, out: &mut [f32]) -> usize {
        if self.sh.ack_gen.load(Acquire) != self.local_gen { out.fill(0.0); return 0; } // seek not yet serviced: silence
        self.sh.ring.skip_to(self.sh.flush_at.load(Acquire));
        let n = self.sh.ring.pop(out); out[n..].fill(0.0);
        if n < out.len() && !self.sh.eof.load(Acquire) { self.sh.underruns.fetch_add(1, Relaxed); }
        n / self.channels
    }
    pub fn buffered_frames(&self) -> usize { self.sh.ring.available() / self.channels }
    pub fn underruns(&self) -> u64 { self.sh.underruns.load(Relaxed) }
    pub fn at_end(&self) -> bool { self.sh.eof.load(Acquire) && self.sh.ring.available() == 0 }
}
impl Drop for Player { fn drop(&mut self) { self.sh.stop.store(true, Release); if let Some(t) = self.th.take() { let _ = t.join(); } } }
