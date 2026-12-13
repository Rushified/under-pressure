//! Stream a .upa segment by segment to a WAV (bit-exact).  cargo run --release --example stream_decode -- in.upa out.wav [root|all|ch,ch,..|preset:name]
use underpressure_sdk::{Selection, UpaStream};
use std::io::Write;
fn parse_sel(s: &str) -> Selection {
    match s { "root" => Selection::Root, "all" => Selection::All,
        p if p.starts_with("preset:") => Selection::Preset(p[7..].into()),
        l => Selection::Channels(l.split(',').map(|x| x.parse().expect("channel index")).collect()) }
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<String> = std::env::args().collect();
    let (inp, out) = (a.get(1).ok_or("usage: stream_decode in.upa out.wav [sel]")?, a.get(2).ok_or("missing out.wav")?);
    let sel = parse_sel(a.get(3).map(|s| s.as_str()).unwrap_or("all"));
    let mut st = UpaStream::open(inp)?; let info = st.info(); let nch = st.output_channels(&sel)? as u16;
    let mut w = std::io::BufWriter::new(std::fs::File::create(out)?);
    underpressure_sdk::codec::wav::write_header(&mut w, nch, info.sample_rate, info.float, info.bits_per_sample, info.total_samples)?;
    let t0 = std::time::Instant::now(); let mut buf = Vec::new();
    for seg in st.segments(&sel) { let seg = seg?; buf.clear(); seg.interleave_le(&mut buf); w.write_all(&buf)?; }
    w.flush()?;
    println!("{} ch x {} samples @ {} Hz, read {} of {} bytes ({:.2}%) in {} reads, {:.3} s",
        nch, info.total_samples, info.sample_rate, st.bytes_read(), info.file_size, 100.0 * st.bytes_read() as f64 / info.file_size as f64, st.reads(), t0.elapsed().as_secs_f64());
    Ok(())
}
