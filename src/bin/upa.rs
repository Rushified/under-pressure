use std::collections::HashMap;
use underpressure::*;
use underpressure::wav::{PcmReader, Seg};
fn main() { if let Err(e) = run() { eprintln!("error: {}", e); std::process::exit(1); } }
fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut pos = vec![]; let mut fl: HashMap<String, String> = HashMap::new(); let mut ch_specs: Vec<String> = vec![]; let mut renders: Vec<(String, String)> = vec![]; let mut i = 1;
    while i < args.len() { let a = &args[i]; let a = if a == "-p" { "--level" } else { a.as_str() }; if let Some(k) = a.strip_prefix("--") { if matches!(k, "raw" | "no-root-pred" | "spatial-out" | "adm") { fl.insert(k.into(), "1".into()); } else if k == "channel" { ch_specs.push(args.get(i + 1).cloned().unwrap_or_default()); i += 1; } else if k == "render" { let rv = args.get(i + 1).cloned().unwrap_or_default(); if let Some((rn, rp)) = rv.split_once(':') { renders.push((rn.into(), rp.into())); } else { renders.push(("Render".into(), rv)); } i += 1; } else { fl.insert(k.into(), args.get(i + 1).cloned().unwrap_or_default()); i += 1; } } else { pos.push(a); } i += 1; }
    let th: usize = fl.get("threads").and_then(|t| t.parse().ok()).unwrap_or_else(par::threads_default);
    match args.get(0).map(|s| s.as_str()) {
        Some("encode") => {
            let mut o = EncodeOptions::with_level(Level::Default); o.threads = th;
            if let Ok(v) = std::env::var("UPA_STEP") { underpressure::frame::STEP.store(v.parse().unwrap_or(4), std::sync::atomic::Ordering::Relaxed); }
            { use std::sync::atomic::Ordering::Relaxed;
              if std::env::var("UPA_EXHAUSTIVE").is_ok() { underpressure::frame::PRUNE.store(false, Relaxed); underpressure::entropy::FULL_ADAPT_SEARCH.store(true, Relaxed); }
              if std::env::var("UPA_XFIR").is_ok() { underpressure::frame::XFIR.store(true, Relaxed); }
              if std::env::var("UPA_NO_LMS").is_ok() { underpressure::frame::LMS.store(false, Relaxed); }
              if std::env::var("UPA_NO_STATEFUL").is_ok() { underpressure::frame::STATEFUL.store(false, Relaxed); }
              if std::env::var("UPA_NO_WASTED").is_ok() { underpressure::frame::WASTED.store(false, Relaxed); }
              if std::env::var("UPA_NO_SPARSE").is_ok() { underpressure::frame::SPARSE.store(false, Relaxed); }
              if std::env::var("UPA_NO_FLOAT_CHAIN").is_ok() { underpressure::frame::FLOAT_CHAIN.store(false, Relaxed); } }
            if let Some(v) = fl.get("level") { // v2.4: the CLI lineup is default | max; "fast" is an alias for default (-p = --level)
                let v = if v.eq_ignore_ascii_case("fast") { "default" } else { v.as_str() };
                o.set_level(Level::parse(v).ok_or_else(|| UpaError(format!("--level (-p) must be default|max|ultra (fast = default), got {:?}", v)))?); }
            if let Some(v) = fl.get("frame-ms") { o.frame_ms = v.parse().map_err(|_| UpaError("frame-ms".into()))?; }
            if let Some(v) = fl.get("seg-frames") { o.seg_frames = v.parse().map_err(|_| UpaError("seg-frames".into()))?; }
            if fl.contains_key("frame-ms") || fl.contains_key("seg-frames") || std::env::var("UPA_ST_PRESETS").is_ok() || std::env::var("UPA_NO_TUNING").is_ok() { o.material_tuning = false; }
            if std::env::var("UPA_NO_ROOT_SHIFT").is_ok() { underpressure::frame::ROOT_SHIFT.store(false, std::sync::atomic::Ordering::Relaxed); }
            if let Some(v) = fl.get("root-bits") { o.root_bits = v.parse().map_err(|_| UpaError("root-bits must be 8..24".into()))?; }
            if let Some(v) = fl.get("max-order") { o.max_order = v.parse().map_err(|_| UpaError("max-order".into()))?; }
            if let Some(v) = fl.get("root") { o.root = RootMode::parse(v).ok_or_else(|| UpaError(format!("--root must be auto|downmix|pair:a,b, got {:?}", v)))?; }
            if fl.contains_key("no-root-pred") { o.root_pred = false; }
            if let Some(v) = fl.get("layout") { o.layout_az = Some(v.split(',').map(|x| x.parse().unwrap_or(0.0)).collect()); }
            if let Some(v) = fl.get("spatial") { o.spatial_json = Some(v.clone()); }
            for cs in &ch_specs { o.descriptors.push(underpressure::adm::parse_cli_channel_spec(cs)?); }
            if let Some(v) = fl.get("max-seconds") { o.max_seconds = v.parse().ok(); }
            if let Some(v) = fl.get("preset") { for p in v.split(';') { if let Some((n, l)) = p.split_once('=') { let mut cs = vec![];
                for t in l.split(',') { if let Some((a, b)) = t.split_once('-') { for c in a.parse::<u16>().unwrap()..=b.parse::<u16>().unwrap() { cs.push(c); } } else { cs.push(t.parse().unwrap()); } } o.presets.push((n.into(), cs)); } } }
            let (inp_wav, out_upa, tmp_files): (String, String, Vec<String>) = if fl.contains_key("manifest") || !renders.is_empty() {
                let (base_w, out_u) = if fl.contains_key("manifest") {
                    if pos.is_empty() { return Err(UpaError("usage: upa encode --manifest <manifest.json> <out.upa> [...]".into())); }
                    (None, pos[0].to_string())
                } else {
                    if pos.len() < 2 { return Err(UpaError("usage: upa encode <in.wav> <out.upa> --render <name>:<wav> [...]".into())); }
                    (Some(pos[0]), pos[1].to_string())
                };
                let tmp_w = format!("{}.manifest_tmp.wav", out_u);
                let tmp_sj = format!("{}.manifest_tmp.spatial.json", out_u);
                let (mdescs, mj) = underpressure::adm::assemble_manifest_wav(fl.get("manifest").map(|s| s.as_str()), base_w, &renders, &tmp_w)?;
                let mut combined = mdescs;
                for d in o.descriptors.drain(..) {
                    if let Some(p) = combined.iter().position(|x| x.channel == d.channel) { combined[p] = d; } else { combined.push(d); }
                }
                o.descriptors = combined;
                if let Some(orig_sp) = &o.spatial_json {
                    let orig_txt = std::fs::read_to_string(orig_sp)?;
                    let mut r1 = underpressure::json::parse(&orig_txt)?;
                    let r2 = underpressure::json::parse(&mj)?;
                    if let (underpressure::json::J::Obj(ref mut k1), underpressure::json::J::Obj(k2)) = (&mut r1, r2) {
                        for kv in k2 { k1.retain(|(k, _)| k != &kv.0); k1.push(kv); }
                    }
                    let mut out_j = String::new(); underpressure::json::write(&r1, &mut out_j);
                    std::fs::write(&tmp_sj, &out_j)?;
                } else {
                    std::fs::write(&tmp_sj, &mj)?;
                }
                o.spatial_json = Some(tmp_sj.clone());
                (tmp_w.clone(), out_u, vec![tmp_w, tmp_sj])
            } else {
                (pos[0].to_string(), pos[1].to_string(), vec![])
            };
            let st_res = encode_file(&inp_wav, &out_upa, &o);
            for tf in &tmp_files { let _ = std::fs::remove_file(tf); }
            let st = st_res?;
            if underpressure::frame::stats_on() { use std::sync::atomic::Ordering::Relaxed; use underpressure::frame::*;
                let n = ST_N.load(Relaxed) as f64; eprintln!("STATS samples={} bucket_ideal_bytes={:.0} geometric_ideal_bytes={:.0} coded_bytes={} bucket_bps={:.4} geo_bps={:.4} coded_bps={:.4}",
                    n, ST_BUCKET.load(Relaxed) as f64 / 8000.0, ST_GEO.load(Relaxed) as f64 / 8000.0, st.bytes, ST_BUCKET.load(Relaxed) as f64 / 1000.0 / n, ST_GEO.load(Relaxed) as f64 / 1000.0 / n, st.bytes as f64 * 8.0 / n); }
            let br: Vec<String> = st.branch_bytes.iter().map(|(n, b)| format!("{{\"name\":\"{}\",\"bytes\":{}}}", n, b)).collect();
            println!("{{\"bytes\":{},\"pcm_bytes\":{},\"pct\":{:.4},\"encode_s\":{:.3},\"samples\":{},\"frame_size\":{},\"header_index_bytes\":{},\"spatial_static_bytes\":{},\"downmix_gain\":{:.6},\"branches\":[{}]}}",
                st.bytes, st.pcm_bytes, 100.0 * st.bytes as f64 / st.pcm_bytes as f64, st.secs, st.total_samples, st.frame_size, st.overhead_bytes, st.spatial_static_bytes, st.downmix_master_gain, br.join(","));
        }
        Some("decode") if pos.is_empty() || (pos.len() < 2 && !fl.contains_key("manifest-out")) => { return Err(UpaError("usage: upa decode <in.upa> <out.wav> [--channels root|all|a-b|<group>,...] [--threads n] [--raw] | upa decode <in.upa> --manifest-out <dir>".into())); }
        Some("decode") if fl.contains_key("manifest-out") => {
            let files = underpressure::adm::extract_manifest_wavs(&pos[0], &fl["manifest-out"], th)?;
            let arr: Vec<String> = files.iter().map(|(p, c, f)| format!("{{\"file\":\"{}\",\"channels\":{},\"frames\":{}}}", p.replace('\\', "\\\\").replace('"', "\\\""), c, f)).collect();
            println!("{{\"extracted\":[{}]}}", arr.join(","));
        }
        Some("decode") => {
            let mut u = UpaFile::open(&pos[0])?;
            let q = fl.get("channels").or_else(|| fl.get("group")).map(|s| s.as_str()).unwrap_or("all");
            let sel = u.resolve_channels(q)?;
            let st = decode_upafile_to_file(&mut u, &pos[1], &sel, fl.contains_key("raw"), th)?;
            eprintln!("{{\"bytes_read\":{},\"reads\":{},\"decode_s\":{:.3},\"samples\":{}}}", st.bytes_read, st.reads, st.secs, st.samples);
        }
        Some("verify") => {
            // verify <orig.wav> <file.upa> [--channels sel] [--spatial orig.json]
            let mut rd = PcmReader::open(&pos[0])?; let mut u = UpaFile::open(&pos[1])?; let flen = u.file_len; let hb = u.bytes_read;
            let q = fl.get("channels").or_else(|| fl.get("group")).map(|s| s.as_str()).unwrap_or("all");
            let sel = u.resolve_channels(q)?;
            let want_sp = fl.contains_key("spatial");
            let mut mism = 0u64; let mut cmp_s = 0f64; let mut compared = 0u64;
            let st = u.decode(&sel, th, want_sp, &mut |start, chs| {
                let t = clock(); let n = match &chs[0] { Chan::I(v) => v.len(), Chan::F(v) => v.len() };
                let orig = rd.read_seg(start, n, th)?; let mut k = 0;
                for s in &sel { match s { Sel::Root => { k += 2; } Sel::Ch(c) => { let c = *c as usize;
                    match (&orig, &chs[k]) { (Seg::I(o), Chan::I(d)) => { if o[c] != *d { mism += 1; } } (Seg::F(o), Chan::F(d)) => { if o[c] != *d { mism += 1; } } _ => mism += 1 }
                    compared += n as u64; k += 1; } } }
                cmp_s += clock() - t; Ok(())
            })?;
            let mut sp_ok = String::from("null");
            if want_sp { let orig = std::fs::read_to_string(&fl["spatial"])?; let dec = st.spatial_json.clone().unwrap_or_default(); sp_ok = (orig == dec).to_string();
                if let Some(p) = fl.get("spatial-out-path") { std::fs::write(p, &dec)?; } }
            println!("{{\"bitexact\":{},\"mismatched_channel_segments\":{},\"samples_compared\":{},\"spatial_json_identical\":{},\"bytes_read\":{},\"header_index_bytes\":{},\"upa_bytes\":{},\"pct_of_upa\":{:.3},\"reads\":{},\"decode_s\":{:.3}}}",
                mism == 0, mism, compared, sp_ok, st.bytes_read + hb, hb, flen, 100.0 * (st.bytes_read + hb) as f64 / flen as f64, st.reads, st.secs - cmp_s);
        }
        Some("info") => {
            let mut u = UpaFile::open(&pos[0])?; let descs = u.channel_descriptors().unwrap_or_default(); let adm = u.adm_chunks().unwrap_or_default(); let mf = u.spatial_static_json().ok().flatten().map(|s| underpressure::adm::extract_manifest(&s)).unwrap_or_default(); let h = &u.hdr;
            println!("UPA1 sr={} fmt={} ch={} frame={} seg_frames={} samples={} segments={} root_mode={} root_pred={} branches={} file={} bytes",
                h.sample_rate, h.format, h.channels, h.frame_size, h.frames_per_seg, h.total_samples, h.nseg, h.root_mode, h.root_pred, h.branches.len(), u.file_len);
            let mut tot = vec![0u64; h.branches.len()]; for (_, e) in &u.index { for (b, x) in e.iter().enumerate() { tot[b] += x.0 as u64; } }
            for (b, br) in h.branches.iter().enumerate() {
                let extra = if br.kind == BR_CHANNEL { descs.iter().find(|d| d.channel == br.channel).map(|d| format!(" [name={:?} role={} group={:?}]", d.name, d.role, d.group)).unwrap_or_default() }
                else if h.root_mode == ROOT_PAIR && b == 0 {
                    let pair: Vec<String> = [h.root_a, h.root_b].iter().filter_map(|&c| descs.iter().find(|d| d.channel == c).map(|d| format!("ch{}={:?}({}, {:?})", c, d.name, d.role, d.group))).collect();
                    if pair.is_empty() { String::new() } else { format!(" [{}]", pair.join(", ")) }
                } else { String::new() };
                println!("  [{}] L{} kind={} ch={} {} bytes={}{}", b, br.level, br.kind, br.channel, br.name, tot[b], extra);
            }
            if !adm.is_empty() {
                println!("  adm: bext={} B, chna={} B, axml={} B", adm.bext.as_ref().map_or(0, |v| v.len()), adm.chna.as_ref().map_or(0, |v| v.len()), adm.axml.as_ref().map_or(0, |v| v.len()));
            }
            if !mf.is_empty() {
                println!("  manifest: {} entries ({})", mf.len(), mf.iter().map(|e| format!("{}:{}ch@{}f[{}]", e.file, e.channels.len(), e.frames, e.role)).collect::<Vec<_>>().join(", "));
            }
            for (n, l) in &h.presets { println!("  preset {} = {:?}", n, l); }
        }
        _ => { eprintln!("usage: upa encode <in.wav> <out.upa> [--level|-p default|max|ultra (fast = default)] [--root auto|downmix|pair:a,b] [--spatial f.json] [--threads n]\n       upa decode|verify|info ...\n  --level fast: 16-bit master (long frames, presets 1-8; other input 1-5) | default (omitted): general (16-bit long frames 1-6, 24-bit 1-7, float pair-root chains) | max: 24-bit+/float/spatial, tries several plans in parallel, keeps the smallest
  --root-bits 24|16: precision of the downmix root of float files (default 24); UPA_ST_PRESETS=1,2,.. overrides\n  --root auto (omitted): stereo input -> pair:0,1 (no redundant branches); mono / >2 ch -> downmix"); std::process::exit(2); }
    }
    Ok(())
}
