//! Print the Level 3 spatial scene (reads only the spatial leaves, a few KB).
use underpressure_sdk::UpaStream;
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("usage: spatial in.upa")?;
    let mut st = UpaStream::open(&path)?; let info = st.info();
    let Some(scene) = st.spatial_scene()? else { println!("no Level 3 spatial metadata"); return Ok(()) };
    println!("spatial scene: {} Hz metadata, {} bed speakers, {} objects ({} bytes read of {})", scene.metadata_rate_hz, scene.bed.len(), scene.objects.len(), st.bytes_read(), info.file_size);
    for (i, o) in scene.objects.iter().enumerate() {
        let p0 = scene.position(i, 0.0); let p1 = scene.position(i, info.duration_secs() / 2.0);
        println!("  obj {} ch{} {:?}: t=0 az {:.1} el {:.1} dist {:.2} | t={:.1}s az {:.1} el {:.1} dist {:.2}", o.id, o.channel, o.name,
            p0.azimuth_deg, p0.elevation_deg, p0.distance_m, info.duration_secs() / 2.0, p1.azimuth_deg, p1.elevation_deg, p1.distance_m);
    }
    Ok(())
}
