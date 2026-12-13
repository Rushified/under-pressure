//! Seek / start latency benchmark: decode time of one 1-second segment (what a player waits for before the first
//! sample after a start or seek), for every segment of a file.
//!
//!   cargo run --release --example seek_latency -- file.upa [file2.upa ...]
//!
//! Rows: full Level 2 selection with 1 / 2 / N codec threads, and (stepped start) Level 1 root only, then the full
//! selection right after the root (reusing the cached root).
use std::time::Instant;
use underpressure_sdk::{Selection, UpaStream};

fn stats(mut v: Vec<f64>) -> (f64, f64, f64) {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let med = v[v.len() / 2]; let mean = v.iter().sum::<f64>() / v.len() as f64; (med, mean, *v.last().unwrap())
}
fn row(name: &str, v: Vec<f64>) { let (m, a, x) = stats(v); println!("  {:<44} median {:>7.1} ms  mean {:>7.1} ms  max {:>7.1} ms", name, m, a, x); }

fn main() {
    let files: Vec<String> = std::env::args().skip(1).collect();
    let ncpu = underpressure_sdk::codec::par::threads_default();
    for f in &files {
        let mut s = UpaStream::open(f).expect("open");
        let i = s.info(); let n = i.segments;
        println!("{}: {} ch, {} Hz, {} segments of {} samples, {} cpus", f, i.channels, i.sample_rate, n, i.segment_samples, ncpu);
        // warm the page cache
        for seg in 0..n { s.decode_segment(seg, &Selection::Root).unwrap(); }
        for th in [1usize, 2, ncpu] {
            s.set_threads(th); let mut v = vec![];
            for seg in 0..n { let t = Instant::now(); s.decode_segment(seg, &Selection::All).unwrap(); v.push(t.elapsed().as_secs_f64() * 1e3); }
            row(&format!("full L2 ({} thread{})", th, if th == 1 { "" } else { "s" }), v);
        }
        s.set_threads(ncpu);
        let (mut r, mut p, mut tot) = (vec![], vec![], vec![]);
        for seg in 0..n {
            let t = Instant::now(); let mut t_root = 0.0;
            s.decode_segment_root_first(seg, &Selection::All, |_root| { t_root = t.elapsed().as_secs_f64() * 1e3; }).unwrap();
            let all = t.elapsed().as_secs_f64() * 1e3; r.push(t_root); p.push(all - t_root); tot.push(all);
        }
        row("stepped: L1 root first audio", r);
        row(&format!("stepped: full L2 after root ({} threads)", ncpu), p);
        row("stepped: root + full total", tot);
    }
}
