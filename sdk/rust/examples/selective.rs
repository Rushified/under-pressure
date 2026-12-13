//! Selective / HTTP-Range style decoding: plan the byte ranges, then decode only one channel of one segment
//! through a closure source that logs every range request.
use underpressure_sdk::{FnSource, Selection, UpaStream};
use std::{cell::RefCell, rc::Rc};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("usage: selective in.upa")?;
    let bytes = std::fs::read(&path)?; let len = bytes.len() as u64;
    let log = Rc::new(RefCell::new(Vec::<(u64, usize)>::new())); let l2 = log.clone();
    // Stand-in for an HTTP client: GET with "Range: bytes=off-(off+len-1)".
    let src = FnSource::new(len, move |off, buf: &mut [u8]| { l2.borrow_mut().push((off, buf.len())); buf.copy_from_slice(&bytes[off as usize..off as usize + buf.len()]); Ok(()) });
    let mut st = UpaStream::new(src)?; let info = st.info();
    println!("opened: {} ch, {} segments; header+index = {} bytes in {} range requests", info.channels, info.segments, st.bytes_read(), log.borrow().len());
    let mid = info.segments / 2;
    for sel in [Selection::Root, Selection::Channels(vec![info.channels - 1]), Selection::All] {
        let plan = st.segment_ranges(mid, &sel)?; let before = st.bytes_read();
        let seg = st.decode_segment(mid, &sel)?;
        println!("segment {mid} {:?}: {} ch x {} samples, {} range request(s) {:?}, {} bytes", sel, seg.channels(), seg.samples, plan.len(),
            plan.iter().map(|(a, z)| format!("bytes={}-{}", a, z - 1)).collect::<Vec<_>>(), st.bytes_read() - before);
    }
    Ok(())
}
