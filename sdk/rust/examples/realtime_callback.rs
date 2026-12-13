//! Simulated audio device: a background Player decodes ahead while a "callback" pulls 128-frame blocks,
//! with a sample-accurate seek in the middle. The callback path is wait-free and allocation-free.
use underpressure_sdk::{rt::Player, Selection, UpaStream};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("usage: realtime_callback in.upa")?;
    let st = UpaStream::open(&path)?; let sr = st.info().sample_rate as usize;
    let mut p = Player::spawn(st, Selection::Root, 2 * sr)?;
    let block = 128; let mut buf = vec![0f32; block * p.channels]; // allocated once, before "real time"
    std::thread::sleep(std::time::Duration::from_millis(300));
    let (mut frames, mut worst) = (0usize, 0f64);
    let period = std::time::Duration::from_secs_f64(block as f64 / sr as f64); let mut next = std::time::Instant::now();
    for i in 0..2000 {
        if i == 1000 { p.seek(5 * sr as u64 + 123); }
        next += period; if let Some(d) = next.checked_duration_since(std::time::Instant::now()) { std::thread::sleep(d); } // pace like a sound card
        let t = std::time::Instant::now(); frames += p.render(&mut buf); worst = worst.max(t.elapsed().as_secs_f64());
    }
    println!("{} ch, block {} frames ({:.2} ms @ {} Hz): rendered {} frames, worst render() {:.1} us, underruns {}",
        p.channels, block, 1000.0 * block as f64 / sr as f64, sr, frames, worst * 1e6, p.underruns());
    Ok(())
}
