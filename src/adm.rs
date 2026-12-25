//! v2.4: ADM BWF (ITU-R BS.2076 / BS.2088 chna + axml + bext) and per-channel descriptor table.
//! Stored inside the existing spatial static blob ("upa_channels" and "upa_adm" keys) plus header presets,
//! so profile 0x04/0x05 backward compatibility and all audio decoders (x86/ARM/WASM) are unaffected.
use crate::json::{self, J};
use crate::wav::AdmChunks;
use crate::{err, Result};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChanDesc {
    pub channel: u16,
    pub id: String,
    pub name: String,
    pub role: String,
    pub group: String,
}

#[derive(Clone, Debug)]
pub struct ChnaEntry {
    pub track_index: u16, // 1-based in ADM chna
    pub track_uid: String,
    pub track_format_id: String,
    pub pack_format_id: String,
}

// --- Standard base64 (RFC 4648) without external crates ---
const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
pub fn b64_encode(src: &[u8]) -> String {
    let mut out = String::with_capacity((src.len() + 2) / 3 * 4);
    for ch in src.chunks(3) {
        let b0 = ch[0] as u32;
        let b1 = if ch.len() > 1 { ch[1] as u32 } else { 0 };
        let b2 = if ch.len() > 2 { ch[2] as u32 } else { 0 };
        let v = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64[((v >> 18) & 63) as usize] as char);
        out.push(B64[((v >> 12) & 63) as usize] as char);
        out.push(if ch.len() > 1 { B64[((v >> 6) & 63) as usize] as char } else { '=' });
        out.push(if ch.len() > 2 { B64[(v & 63) as usize] as char } else { '=' });
    }
    out
}
pub fn b64_decode(src: &str) -> Result<Vec<u8>> {
    let mut dec = [0xffu8; 256];
    for (i, &c) in B64.iter().enumerate() { dec[c as usize] = i as u8; }
    let bytes: Vec<u8> = src.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if bytes.len() % 4 != 0 { return err("bad base64 length"); }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for ch in bytes.chunks(4) {
        let mut vals = [0u32; 4]; let mut pad = 0;
        for i in 0..4 {
            if ch[i] == b'=' { pad += 1; vals[i] = 0; }
            else { let v = dec[ch[i] as usize]; if v == 0xff { return err("bad base64 char"); } vals[i] = v as u32; }
        }
        let v = (vals[0] << 18) | (vals[1] << 12) | (vals[2] << 6) | vals[3];
        out.push((v >> 16) as u8);
        if pad < 2 { out.push(((v >> 8) & 0xff) as u8); }
        if pad < 1 { out.push((v & 0xff) as u8); }
    }
    Ok(out)
}

fn trim_ascii_nul(b: &[u8]) -> String {
    let end = b.iter().position(|&x| x == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).trim().to_string()
}

/// Parse ITU-R BS.2076 / BS.2088 binary `chna` chunk.
pub fn parse_chna(data: &[u8]) -> Vec<ChnaEntry> {
    if data.len() < 4 { return vec![]; }
    let num_uids = u16::from_le_bytes([data[2], data[3]]) as usize;
    let mut out = Vec::new();
    let max_entries = ((data.len() - 4) / 40).min(num_uids.max((data.len() - 4) / 40));
    for i in 0..max_entries {
        let e = &data[4 + i * 40..4 + (i + 1) * 40];
        let track_index = u16::from_le_bytes([e[0], e[1]]);
        if track_index == 0 { continue; }
        let track_uid = trim_ascii_nul(&e[2..14]);
        let track_format_id = trim_ascii_nul(&e[14..28]);
        let pack_format_id = trim_ascii_nul(&e[28..39]);
        out.push(ChnaEntry { track_index, track_uid, track_format_id, pack_format_id });
    }
    out
}

fn xml_attr(tag: &str, name: &str) -> Option<String> {
    for q in ['"', '\''] {
        let pat = format!("{}={}", name, q);
        if let Some(i) = tag.find(&pat) {
            let rest = &tag[i + pat.len()..];
            if let Some(e) = rest.find(q) { return Some(rest[..e].to_string()); }
        }
    }
    None
}

fn role_from_adm_type(t: &str) -> &'static str {
    let tl = t.to_ascii_lowercase();
    if tl.contains("directspeakers") || tl == "0001" { "bed" }
    else if tl.contains("objects") || tl == "0003" { "object" }
    else if tl.contains("hoa") || tl == "0004" { "hoa" }
    else if tl.contains("binaural") || tl == "0005" { "binaural" }
    else if tl.contains("matrix") || tl == "0002" { "matrix" }
    else { "object" }
}

/// Lightweight ADM `axml` + `chna` extractor -> per-channel descriptor table.
pub fn parse_adm_descriptors(adm: &AdmChunks, nch: u16) -> Vec<ChanDesc> {
    let chna = adm.chna.as_deref().map(parse_chna).unwrap_or_default();
    // Parse axml for audioContent, audioObject, audioPackFormat, audioChannelFormat, audioTrackFormat
    let mut content_name: HashMap<String, String> = HashMap::new(); // contentID -> name
    let mut obj_to_content: HashMap<String, String> = HashMap::new(); // objectID -> contentName
    let mut obj_name: HashMap<String, String> = HashMap::new(); // objectID -> name
    let mut uid_to_obj: HashMap<String, String> = HashMap::new(); // trackUID -> objectID
    let mut pack_to_obj: HashMap<String, String> = HashMap::new(); // packFormatID -> objectID
    let mut cf_info: HashMap<String, (String, String)> = HashMap::new(); // channelFormatID -> (name, role)
    let mut cf_order: Vec<(String, String, String)> = Vec::new(); // (id, name, role)
    let mut tf_to_cf: HashMap<String, String> = HashMap::new(); // trackFormatID -> channelFormatID
    let mut pf_info: HashMap<String, (String, String)> = HashMap::new(); // packFormatID -> (name, role)

    if let Some(axml) = adm.axml.as_deref() {
        let xml = String::from_utf8_lossy(axml);
        let mut cur_content_id: Option<String> = None;
        let mut cur_obj_id: Option<String> = None;
        let mut cur_tf_id: Option<String> = None;
        let mut pos = 0;
        let bytes = xml.as_bytes();
        while pos < bytes.len() {
            let Some(lt) = xml[pos..].find('<') else { break };
            let s = pos + lt;
            let Some(gt) = xml[s..].find('>') else { break };
            let tag = &xml[s + 1..s + gt];
            pos = s + gt + 1;
            let t = tag.trim();
            if t.starts_with("!--") || t.starts_with('?') { continue; }
            if t.starts_with('/') {
                let end_name = t[1..].split_whitespace().next().unwrap_or("");
                if end_name.ends_with("audioContent") { cur_content_id = None; }
                else if end_name.ends_with("audioObject") { cur_obj_id = None; }
                else if end_name.ends_with("audioTrackFormat") { cur_tf_id = None; }
                continue;
            }
            let tag_name = t.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
            let local = tag_name.rsplit(':').next().unwrap_or(tag_name);
            let self_close = t.ends_with('/');
            let text_content = if !self_close {
                xml[pos..].find('<').map(|k| xml[pos..pos + k].trim().to_string()).unwrap_or_default()
            } else { String::new() };
            match local {
                "audioContent" => {
                    if let Some(id) = xml_attr(t, "audioContentID") {
                        let nm = xml_attr(t, "audioContentName").unwrap_or_else(|| id.clone());
                        content_name.insert(id.clone(), nm);
                        if !self_close { cur_content_id = Some(id); }
                    }
                }
                "audioObjectIDRef" => {
                    if let Some(cid) = &cur_content_id {
                        if let Some(cn) = content_name.get(cid) {
                            if !text_content.is_empty() { obj_to_content.insert(text_content, cn.clone()); }
                        }
                    }
                }
                "audioObject" => {
                    if let Some(id) = xml_attr(t, "audioObjectID") {
                        let nm = xml_attr(t, "audioObjectName").unwrap_or_else(|| id.clone());
                        obj_name.insert(id.clone(), nm);
                        if !self_close { cur_obj_id = Some(id); }
                    }
                }
                "audioTrackUIDRef" => {
                    if let Some(oid) = &cur_obj_id {
                        if !text_content.is_empty() { uid_to_obj.insert(text_content, oid.clone()); }
                    }
                }
                "audioPackFormatIDRef" => {
                    if let Some(oid) = &cur_obj_id {
                        if !text_content.is_empty() { pack_to_obj.insert(text_content, oid.clone()); }
                    }
                }
                "audioPackFormat" => {
                    if let Some(id) = xml_attr(t, "audioPackFormatID") {
                        let nm = xml_attr(t, "audioPackFormatName").unwrap_or_default();
                        let td = xml_attr(t, "typeDefinition").or_else(|| xml_attr(t, "typeLabel")).unwrap_or_default();
                        pf_info.insert(id, (nm, role_from_adm_type(&td).to_string()));
                    }
                }
                "audioChannelFormat" => {
                    if let Some(id) = xml_attr(t, "audioChannelFormatID") {
                        let nm = xml_attr(t, "audioChannelFormatName").unwrap_or_else(|| id.clone());
                        let td = xml_attr(t, "typeDefinition").or_else(|| xml_attr(t, "typeLabel")).unwrap_or_default();
                        let role = role_from_adm_type(&td).to_string();
                        cf_info.insert(id.clone(), (nm.clone(), role.clone()));
                        cf_order.push((id, nm, role));
                    }
                }
                "audioTrackFormat" => {
                    if let Some(id) = xml_attr(t, "audioTrackFormatID") {
                        if !self_close { cur_tf_id = Some(id); }
                    }
                }
                "audioStreamFormatIDRef" => {
                    // Fallback: AT_00010001_01 -> AC_00010001
                    if let Some(tf) = &cur_tf_id {
                        if tf.starts_with("AT_") && tf.len() >= 11 {
                            if let Some(x) = tf.get(3..11) { tf_to_cf.insert(tf.clone(), format!("AC_{}", x)); }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let mut by_ch: BTreeMap<u16, ChanDesc> = BTreeMap::new();
    for e in &chna {
        let ch = e.track_index.saturating_sub(1);
        if ch >= nch || by_ch.contains_key(&ch) { continue; }
        let oid = uid_to_obj.get(&e.track_uid).or_else(|| pack_to_obj.get(&e.pack_format_id));
        let cf_id = tf_to_cf.get(&e.track_format_id).cloned().or_else(|| {
            if e.track_format_id.starts_with("AT_") && e.track_format_id.len() >= 11 {
                e.track_format_id.get(3..11).map(|x| format!("AC_{}", x))
            } else { None }
        });
        let (cf_nm, cf_role) = cf_id.as_ref().and_then(|k| cf_info.get(k)).cloned().unwrap_or_default();
        let (pf_nm, pf_role) = pf_info.get(&e.pack_format_id).cloned().unwrap_or_default();
        let o_nm = oid.and_then(|id| obj_name.get(id)).cloned().unwrap_or_default();
        let c_nm = oid.and_then(|id| obj_to_content.get(id)).cloned().unwrap_or_default();
        let name = if !cf_nm.is_empty() { cf_nm } else if !o_nm.is_empty() { o_nm.clone() } else if !e.track_uid.is_empty() { e.track_uid.clone() } else { format!("ch{}", ch) };
        let role = if !cf_role.is_empty() { cf_role } else if !pf_role.is_empty() { pf_role } else { "object".to_string() };
        let group = match (c_nm.is_empty(), o_nm.is_empty()) {
            (false, false) if c_nm != o_nm => format!("{}/{}", c_nm, o_nm),
            (false, _) => c_nm,
            (true, false) => o_nm,
            (true, true) => pf_nm,
        };
        let id = if !e.track_uid.is_empty() { e.track_uid.clone() } else { format!("ch{}", ch) };
        by_ch.insert(ch, ChanDesc { channel: ch, id, name, role, group });
    }
    if by_ch.is_empty() && !cf_order.is_empty() {
        for (i, (id, name, role)) in cf_order.into_iter().take(nch as usize).enumerate() {
            by_ch.insert(i as u16, ChanDesc { channel: i as u16, id, name, role, group: String::new() });
        }
    }
    by_ch.into_values().collect()
}

/// Generate header presets for every slash-delimited group path prefix and every non-empty role.
pub fn presets_from_descriptors(descs: &[ChanDesc]) -> Vec<(String, Vec<u16>)> {
    let mut map: BTreeMap<String, BTreeSet<u16>> = BTreeMap::new();
    for d in descs {
        if !d.group.is_empty() {
            let mut acc = String::new();
            for part in d.group.split('/').filter(|p| !p.is_empty()) {
                if !acc.is_empty() { acc.push('/'); }
                acc.push_str(part);
                map.entry(acc.clone()).or_default().insert(d.channel);
            }
        }
        if !d.role.is_empty() {
            map.entry(d.role.clone()).or_default().insert(d.channel);
        }
    }
    map.into_iter().map(|(k, v)| (k, v.into_iter().collect())).collect()
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn json_unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('/') => out.push('/'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('u') => {
                    let h: String = it.by_ref().take(4).collect();
                    if let Ok(v) = u32::from_str_radix(&h, 16) {
                        if let Some(ch) = char::from_u32(v) { out.push(ch); }
                    }
                }
                Some(o) => { out.push('\\'); out.push(o); }
                None => break,
            }
        } else { out.push(c); }
    }
    out
}

/// Merge `upa_channels` and `upa_adm` into an optional spatial JSON string.
/// Returns `existing` untouched when both `descs` and `adm` are empty.
pub fn merge_into_spatial_json(existing: Option<&str>, descs: &[ChanDesc], adm: &AdmChunks) -> Result<Option<String>> {
    if descs.is_empty() && adm.is_empty() { return Ok(existing.map(|s| s.to_string())); }
    let mut root = match existing {
        Some(txt) => json::parse(txt)?,
        None => J::Obj(vec![]),
    };
    let J::Obj(ref mut kvs) = root else { return err("spatial json root must be object"); };
    if !descs.is_empty() {
        kvs.retain(|(k, _)| k != "upa_channels");
        let arr: Vec<J> = descs.iter().map(|d| {
            let mut o = vec![
                ("channel".into(), J::Num(d.channel.to_string())),
                ("id".into(), J::Str(json_escape(&d.id))),
                ("name".into(), J::Str(json_escape(&d.name))),
                ("role".into(), J::Str(json_escape(&d.role))),
            ];
            if !d.group.is_empty() { o.push(("group".into(), J::Str(json_escape(&d.group)))); }
            J::Obj(o)
        }).collect();
        kvs.push(("upa_channels".into(), J::Arr(arr)));
    }
    if !adm.is_empty() {
        kvs.retain(|(k, _)| k != "upa_adm");
        let mut ao = vec![];
        if let Some(b) = &adm.bext { ao.push(("bext_b64".into(), J::Str(b64_encode(b)))); }
        if let Some(b) = &adm.chna { ao.push(("chna_b64".into(), J::Str(b64_encode(b)))); }
        if let Some(b) = &adm.axml { ao.push(("axml_b64".into(), J::Str(b64_encode(b)))); }
        kvs.push(("upa_adm".into(), J::Obj(ao)));
    }
    let mut out = String::new();
    json::write(&root, &mut out);
    Ok(Some(out))
}

pub fn extract_descriptors(json_text: &str) -> Vec<ChanDesc> {
    let Ok(J::Obj(kvs)) = json::parse(json_text) else { return vec![]; };
    let Some((_, J::Arr(items))) = kvs.iter().find(|(k, _)| k == "upa_channels") else { return vec![]; };
    let mut out = Vec::new();
    for it in items {
        let J::Obj(fs) = it else { continue };
        let get_s = |k: &str| fs.iter().find(|(x, _)| x == k).and_then(|(_, v)| match v { J::Str(s) => Some(json_unescape(s)), _ => None }).unwrap_or_default();
        let ch = fs.iter().find(|(x, _)| x == "channel").and_then(|(_, v)| match v { J::Num(n) => n.parse::<u16>().ok(), _ => None });
        if let Some(channel) = ch {
            out.push(ChanDesc { channel, id: get_s("id"), name: get_s("name"), role: get_s("role"), group: get_s("group") });
        }
    }
    out
}

pub fn extract_adm_chunks(json_text: &str) -> Result<AdmChunks> {
    let Ok(J::Obj(kvs)) = json::parse(json_text) else { return Ok(AdmChunks::default()); };
    let Some((_, J::Obj(fs))) = kvs.iter().find(|(k, _)| k == "upa_adm") else { return Ok(AdmChunks::default()); };
    let get_b = |k: &str| -> Result<Option<Vec<u8>>> {
        match fs.iter().find(|(x, _)| x == k) {
            Some((_, J::Str(s))) => Ok(Some(b64_decode(s)?)),
            _ => Ok(None),
        }
    };
    Ok(AdmChunks { bext: get_b("bext_b64")?, chna: get_b("chna_b64")?, axml: get_b("axml_b64")? })
}

/// Parse CLI `--channel <ch>:<name>[:<role>[:<group>]]` specification.
pub fn parse_cli_channel_spec(s: &str) -> Result<ChanDesc> {
    let parts: Vec<&str> = s.splitn(4, ':').collect();
    if parts.len() < 2 { return err(format!("--channel expects ch:name[:role[:group]], got {:?}", s)); }
    let channel: u16 = parts[0].parse().map_err(|_| crate::UpaError(format!("bad channel index in {:?}", s)))?;
    let name = parts[1].to_string();
    let role = parts.get(2).copied().unwrap_or("stem").to_string();
    let group = parts.get(3).copied().unwrap_or("").to_string();
    Ok(ChanDesc { channel, id: format!("ch{}", channel), name, role, group })
}


// --- v2.4 PLAN 8: ADM audioBlockFormat position keyframe series ---

#[derive(Clone, Debug)]
pub struct AdmKeyframe {
    pub t: f64,
    pub az: f64,
    pub el: f64,
    pub dist: f64,
    pub gain: f64,
}

/// Parse ADM timecode HH:MM:SS.sssss or fractional HH:MM:SS.numSdenom into seconds.
pub fn parse_adm_time(s: &str) -> Option<f64> {
    let s = s.trim();
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() != 3 { return None; }
    let h: f64 = parts[0].parse().ok()?;
    let m: f64 = parts[1].parse().ok()?;
    let sec = if let Some((num_s, den_s)) = parts[2].split_once('S') {
        let (whole, frac) = match num_s.split_once('.') {
            Some((w, f)) => (w.parse::<f64>().ok()?, f.parse::<f64>().ok()?),
            None => (num_s.parse::<f64>().ok()?, 0.0),
        };
        let den: f64 = den_s.parse().ok()?;
        if den <= 0.0 { return None; }
        whole + frac / den
    } else {
        parts[2].parse::<f64>().ok()?
    };
    Some(h * 3600.0 + m * 60.0 + sec)
}

/// Extract per-channel position/gain keyframes from ADM axml audioBlockFormat elements.
pub fn parse_adm_keyframes(adm: &AdmChunks, nch: u16) -> BTreeMap<u16, Vec<AdmKeyframe>> {
    let Some(axml) = adm.axml.as_deref() else { return BTreeMap::new(); };
    let chna = adm.chna.as_deref().map(parse_chna).unwrap_or_default();
    let mut cf_to_ch: HashMap<String, u16> = HashMap::new();
    for e in &chna {
        let ch = e.track_index.saturating_sub(1);
        if ch >= nch { continue; }
        if e.track_format_id.starts_with("AT_") && e.track_format_id.len() >= 11 {
            if let Some(x) = e.track_format_id.get(3..11) { cf_to_ch.entry(format!("AC_{}", x)).or_insert(ch); }
        }
    }
    let xml = String::from_utf8_lossy(axml);
    let bytes = xml.as_bytes();
    let mut pos = 0usize;
    let mut cur_cf: Option<String> = None;
    let mut in_bf = false;
    let mut bf_t = 0.0f64;
    let mut bf_az: Option<f64> = None;
    let mut bf_el: Option<f64> = None;
    let mut bf_dist: Option<f64> = None;
    let mut bf_x: Option<f64> = None;
    let mut bf_y: Option<f64> = None;
    let mut bf_z: Option<f64> = None;
    let mut bf_gain = 1.0f64;
    let mut bf_has_pos = false;
    let mut raw: HashMap<String, Vec<AdmKeyframe>> = HashMap::new();
    let mut cf_order: Vec<String> = Vec::new();

    while pos < bytes.len() {
        let Some(lt) = xml[pos..].find('<') else { break };
        let s = pos + lt;
        let Some(gt) = xml[s..].find('>') else { break };
        let tag = &xml[s + 1..s + gt];
        pos = s + gt + 1;
        let t = tag.trim();
        if t.starts_with("!--") || t.starts_with('?') { continue; }
        if t.starts_with('/') {
            let end_name = t[1..].split_whitespace().next().unwrap_or("");
            let local = end_name.rsplit(':').next().unwrap_or(end_name);
            if local == "audioBlockFormat" && in_bf {
                if bf_has_pos {
                    let (az, el, dist) = if bf_az.is_some() || bf_el.is_some() || bf_dist.is_some() {
                        (bf_az.unwrap_or(0.0), bf_el.unwrap_or(0.0), bf_dist.unwrap_or(1.0))
                    } else {
                        let (x, y, z) = (bf_x.unwrap_or(0.0), bf_y.unwrap_or(1.0), bf_z.unwrap_or(0.0));
                        let d = (x * x + y * y + z * z).sqrt().max(1e-9);
                        let az = (-x).atan2(y).to_degrees();
                        let el = (z / d).clamp(-1.0, 1.0).asin().to_degrees();
                        (az, el, d)
                    };
                    if let Some(cf) = &cur_cf {
                        raw.entry(cf.clone()).or_default().push(AdmKeyframe { t: bf_t, az, el, dist, gain: bf_gain });
                    }
                }
                in_bf = false;
            } else if local == "audioChannelFormat" {
                cur_cf = None;
                in_bf = false;
            }
            continue;
        }
        let tag_name = t.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
        let local = tag_name.rsplit(':').next().unwrap_or(tag_name);
        let self_close = t.ends_with('/');
        let text_content = if !self_close {
            xml[pos..].find('<').map(|k| xml[pos..pos + k].trim().to_string()).unwrap_or_default()
        } else { String::new() };
        match local {
            "audioChannelFormat" => {
                if let Some(id) = xml_attr(t, "audioChannelFormatID") {
                    if !cf_order.contains(&id) { cf_order.push(id.clone()); }
                    if !self_close { cur_cf = Some(id); }
                }
            }
            "audioBlockFormat" if cur_cf.is_some() && !self_close => {
                in_bf = true;
                bf_t = xml_attr(t, "rtime").and_then(|v| parse_adm_time(&v)).unwrap_or(0.0);
                bf_az = None; bf_el = None; bf_dist = None;
                bf_x = None; bf_y = None; bf_z = None;
                bf_gain = 1.0; bf_has_pos = false;
            }
            "position" if in_bf => {
                if let (Some(coord), Ok(val)) = (xml_attr(t, "coordinate"), text_content.parse::<f64>()) {
                    bf_has_pos = true;
                    match coord.as_str() {
                        "azimuth" => bf_az = Some(val),
                        "elevation" => bf_el = Some(val),
                        "distance" => bf_dist = Some(val),
                        "X" => bf_x = Some(val),
                        "Y" => bf_y = Some(val),
                        "Z" => bf_z = Some(val),
                        _ => {}
                    }
                }
            }
            "gain" if in_bf => {
                if let Ok(val) = text_content.parse::<f64>() {
                    let is_db = xml_attr(t, "gainUnit").map(|u| u.eq_ignore_ascii_case("dB")).unwrap_or(false);
                    bf_gain = if is_db { 10.0f64.powf(val / 20.0) } else { val };
                }
            }
            _ => {}
        }
    }

    let mut out: BTreeMap<u16, Vec<AdmKeyframe>> = BTreeMap::new();
    for (idx, cf_id) in cf_order.iter().enumerate() {
        let Some(mut kfs) = raw.remove(cf_id) else { continue };
        if kfs.len() < 2 { continue; }
        let ch = cf_to_ch.get(cf_id).copied().unwrap_or(idx as u16);
        if ch >= nch { continue; }
        kfs.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
        out.insert(ch, kfs);
    }
    out
}

fn interp_kf(kfs: &[AdmKeyframe], t: f64) -> (f64, f64, f64, f64) {
    if t <= kfs[0].t { return (kfs[0].az, kfs[0].el, kfs[0].dist, kfs[0].gain); }
    let last = &kfs[kfs.len() - 1];
    if t >= last.t { return (last.az, last.el, last.dist, last.gain); }
    let i = kfs.partition_point(|k| k.t <= t).saturating_sub(1).min(kfs.len() - 2);
    let (a, b) = (&kfs[i], &kfs[i + 1]);
    let dt = (b.t - a.t).max(1e-9);
    let u = ((t - a.t) / dt).clamp(0.0, 1.0);
    (a.az + (b.az - a.az) * u, a.el + (b.el - a.el) * u, a.dist + (b.dist - a.dist) * u, a.gain + (b.gain - a.gain) * u)
}

/// Merge ADM audioBlockFormat keyframe trajectories into spatial JSON as Level 3 object series
/// when the existing spatial JSON does not already define "objects".
pub fn merge_adm_keyframes_into_spatial_json(
    existing: Option<&str>,
    keyframes: &BTreeMap<u16, Vec<AdmKeyframe>>,
    descs: &[ChanDesc],
    dur_s: f64,
) -> Result<Option<String>> {
    if keyframes.is_empty() || dur_s <= 0.0 { return Ok(existing.map(|s| s.to_string())); }
    let mut root = match existing {
        Some(txt) => json::parse(txt)?,
        None => J::Obj(vec![]),
    };
    let J::Obj(ref mut kvs) = root else { return err("spatial json root must be object"); };
    if kvs.iter().any(|(k, _)| k == "objects") {
        let mut out = String::new(); json::write(&root, &mut out); return Ok(Some(out));
    }
    let mut min_dt = f64::INFINITY;
    for kfs in keyframes.values() {
        for w in kfs.windows(2) {
            let dt = w[1].t - w[0].t;
            if dt > 1e-4 { min_dt = min_dt.min(dt); }
        }
    }
    let md_rate: u64 = if min_dt < 0.04 { 50 } else if min_dt < 0.08 { 20 } else { 10 };
    let n_steps = (dur_s * md_rate as f64).ceil().max(1.0) as usize + 1;
    let mut objs = Vec::with_capacity(keyframes.len());
    for (&ch, kfs) in keyframes {
        let nm = descs.iter().find(|d| d.channel == ch).map(|d| d.name.clone()).unwrap_or_else(|| format!("ch{}", ch));
        let (mut azs, mut els, mut dsts, mut gs) = (Vec::with_capacity(n_steps), Vec::with_capacity(n_steps), Vec::with_capacity(n_steps), Vec::with_capacity(n_steps));
        for i in 0..n_steps {
            let t = i as f64 / md_rate as f64;
            let (az, el, d, g) = interp_kf(kfs, t);
            azs.push(J::Num(crate::spatial::fmt_num((az * 1000.0).round() as i64, 3, 1)));
            els.push(J::Num(crate::spatial::fmt_num((el * 1000.0).round() as i64, 3, 1)));
            dsts.push(J::Num(crate::spatial::fmt_num((d * 1000.0).round() as i64, 3, 1)));
            gs.push(J::Num(crate::spatial::fmt_num((g * 10000.0).round() as i64, 4, 1)));
        }
        objs.push(J::Obj(vec![
            ("channel".into(), J::Num(ch.to_string())),
            ("name".into(), J::Str(json_escape(&nm))),
            ("azimuth_deg".into(), J::Arr(azs)),
            ("elevation_deg".into(), J::Arr(els)),
            ("distance".into(), J::Arr(dsts)),
            ("gain_linear".into(), J::Arr(gs)),
        ]));
    }
    kvs.retain(|(k, _)| k != "metadata_frame_rate_hz");
    kvs.push(("metadata_frame_rate_hz".into(), J::Num(md_rate.to_string())));
    kvs.push(("objects".into(), J::Arr(objs)));
    let mut out = String::new();
    json::write(&root, &mut out);
    Ok(Some(out))
}

// --- v2.4 PLAN 8: --manifest for stem folders + derived renders ---

#[derive(Clone, Debug)]
pub struct ManifestEntry {
    pub file: String,
    pub channels: Vec<u16>,
    pub frames: u64,
    pub role: String,
    pub group: String,
    pub names: Vec<String>,
}

/// Assemble stems + optional derived renders into one temporary interleaved WAV and return
/// (channel descriptors, manifest_spatial_json) for encode_file.
pub fn assemble_manifest_wav(
    manifest_path: Option<&str>,
    base_wav: Option<&str>,
    extra_renders: &[(String, String)],
    tmp_wav: &str,
) -> Result<(Vec<ChanDesc>, String)> {
    use std::path::Path;
    struct InputItem { path: String, rel_name: String, role: String, group: String, name: String, names: Vec<String> }
    let mut items: Vec<InputItem> = Vec::new();
    if let Some(bw) = base_wav {
        let rel = Path::new(bw).file_name().and_then(|s| s.to_str()).unwrap_or("main.wav").to_string();
        items.push(InputItem { path: bw.to_string(), rel_name: rel, role: "stem".into(), group: "Main".into(), name: "Main".into(), names: vec![] });
    }
    if let Some(mp) = manifest_path {
        let base_dir = Path::new(mp).parent().unwrap_or_else(|| Path::new("."));
        let txt = std::fs::read_to_string(mp)?;
        let root = json::parse(&txt)?;
        let J::Obj(kvs) = root else { return err("manifest JSON must be an object"); };
        for (section, default_role) in [("stems", "stem"), ("renders", "render")] {
            if let Some((_, J::Arr(arr))) = kvs.iter().find(|(k, _)| k == section) {
                for it in arr {
                    let J::Obj(fs) = it else { return err("manifest entry must be an object"); };
                    let get_s = |k: &str| fs.iter().find(|(x, _)| x == k).and_then(|(_, v)| match v { J::Str(s) => Some(json_unescape(s)), _ => None }).unwrap_or_default();
                    let file = get_s("file");
                    if file.is_empty() { return err("manifest entry missing file"); }
                    let p = if Path::new(&file).is_absolute() { file.clone() } else { base_dir.join(&file).to_string_lossy().into_owned() };
                    let rel_clean = if Path::new(&file).is_absolute() || Path::new(&file).components().any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::RootDir | std::path::Component::Prefix(_))) {
                        Path::new(&file).file_name().and_then(|s| s.to_str()).unwrap_or("stem.wav").to_string()
                    } else { file.clone() };
                    let role = { let r = get_s("role"); if r.is_empty() { default_role.to_string() } else { r } };
                    let stem_name = {
                        let nm = get_s("name");
                        if !nm.is_empty() { nm } else { Path::new(&file).file_stem().and_then(|s| s.to_str()).unwrap_or("stem").to_string() }
                    };
                    let group = {
                        let g = get_s("group");
                        if !g.is_empty() { g } else if role == "render" { format!("Renders/{}", stem_name) } else { String::new() }
                    };
                    let names: Vec<String> = fs.iter().find(|(x, _)| x == "names").and_then(|(_, v)| match v {
                        J::Arr(a) => Some(a.iter().filter_map(|x| match x { J::Str(s) => Some(json_unescape(s)), _ => None }).collect()),
                        _ => None,
                    }).unwrap_or_default();
                    items.push(InputItem { path: p, rel_name: rel_clean, role, group, name: stem_name, names });
                }
            }
        }
    }
    for (rname, rpath) in extra_renders {
        let rel = Path::new(rpath).file_name().and_then(|s| s.to_str()).unwrap_or("render.wav").to_string();
        items.push(InputItem { path: rpath.clone(), rel_name: rel, role: "render".into(), group: format!("Renders/{}", rname), name: rname.clone(), names: vec![] });
    }
    if items.is_empty() { return err("manifest has no stems or renders"); }

    let mut rdrs = Vec::with_capacity(items.len());
    let mut sr = 0u32; let mut bits = 0u16; let mut float = false;
    let mut total_ch = 0usize; let mut max_frames = 0u64;
    let mut orig_frames = Vec::with_capacity(items.len());
    for (i, it) in items.iter().enumerate() {
        let rd = crate::wav::PcmReader::open(&it.path)?;
        let inf = &rd.info;
        if i == 0 { sr = inf.sample_rate; bits = inf.bits; float = inf.float; }
        else if inf.sample_rate != sr || inf.bits != bits || inf.float != float {
            return err(format!("manifest format mismatch on {}: {}Hz/{}b/f={} vs {}Hz/{}b/f={}", it.path, inf.sample_rate, inf.bits, inf.float, sr, bits, float));
        }
        let nf = inf.data_len / inf.block_align as u64;
        orig_frames.push(nf);
        max_frames = max_frames.max(nf);
        total_ch += inf.channels as usize;
        rdrs.push(rd);
    }
    if total_ch == 0 || total_ch > 4096 { return err("manifest total channels out of range (1..4096)"); }

    let mut descs = Vec::with_capacity(total_ch);
    let mut entries = Vec::with_capacity(items.len());
    let mut ch_cursor = 0u16;
    for (idx, it) in items.iter().enumerate() {
        let nc = rdrs[idx].info.channels;
        let mut chs = Vec::with_capacity(nc as usize);
        let mut names = Vec::with_capacity(nc as usize);
        for k in 0..nc {
            let c = ch_cursor; ch_cursor += 1;
            chs.push(c);
            let nm = it.names.get(k as usize).cloned().unwrap_or_else(|| {
                if nc == 1 { it.name.clone() }
                else if nc == 2 { format!("{}_{}", it.name, if k == 0 { "L" } else { "R" }) }
                else { format!("{}_ch{}", it.name, k + 1) }
            });
            names.push(nm.clone());
            descs.push(ChanDesc { channel: c, id: format!("ch{}", c), name: nm, role: it.role.clone(), group: it.group.clone() });
        }
        entries.push(ManifestEntry { file: it.rel_name.clone(), channels: chs, frames: orig_frames[idx], role: it.role.clone(), group: it.group.clone(), names });
    }

    let bps = (bits / 8) as usize;
    let mut out_f = std::io::BufWriter::with_capacity(1 << 22, std::fs::File::create(tmp_wav)?);
    crate::wav::write_header(&mut out_f, total_ch as u16, sr, float, bits, max_frames)?;
    let chunk_frames = 65536usize;
    let mut pos = 0u64;
    let mut buf = vec![0u8; chunk_frames * total_ch * bps];
    let frame_stride = total_ch * bps;
    while pos < max_frames {
        let cnt = ((max_frames - pos) as usize).min(chunk_frames);
        buf[..cnt * frame_stride].fill(0);
        let mut ch_off = 0usize;
        for (idx, rd) in rdrs.iter_mut().enumerate() {
            let nc = rd.info.channels as usize;
            let avail = orig_frames[idx].saturating_sub(pos).min(cnt as u64) as usize;
            if avail > 0 {
                let sg = rd.read_seg(pos, avail, 1)?;
                match sg {
                    crate::wav::Seg::I(v) => {
                        for k in 0..nc {
                            let c = ch_off + k;
                            for f in 0..avail {
                                let off = f * frame_stride + c * bps;
                                if bits == 16 {
                                    let b = ((v[k][f] >> 8) as i16).to_le_bytes();
                                    buf[off..off + 2].copy_from_slice(&b);
                                } else {
                                    let b = (v[k][f] as i32).to_le_bytes();
                                    buf[off..off + 3].copy_from_slice(&b[..3]);
                                }
                            }
                        }
                    }
                    crate::wav::Seg::F(v) => {
                        for k in 0..nc {
                            let c = ch_off + k;
                            for f in 0..avail {
                                let off = f * frame_stride + c * bps;
                                buf[off..off + 4].copy_from_slice(&v[k][f].to_le_bytes());
                            }
                        }
                    }
                }
            }
            ch_off += nc;
        }
        std::io::Write::write_all(&mut out_f, &buf[..cnt * frame_stride])?;
        pos += cnt as u64;
    }
    std::io::Write::flush(&mut out_f)?;

    let m_arr: Vec<J> = entries.iter().map(|e| {
        let chs: Vec<J> = e.channels.iter().map(|c| J::Num(c.to_string())).collect();
        let mut o = vec![
            ("file".into(), J::Str(json_escape(&e.file))),
            ("channels".into(), J::Arr(chs)),
            ("frames".into(), J::Num(e.frames.to_string())),
            ("role".into(), J::Str(json_escape(&e.role))),
        ];
        if !e.group.is_empty() { o.push(("group".into(), J::Str(json_escape(&e.group)))); }
        J::Obj(o)
    }).collect();
    let root = J::Obj(vec![("upa_manifest".into(), J::Arr(m_arr))]);
    let mut mj = String::new();
    json::write(&root, &mut mj);
    Ok((descs, mj))
}

/// Extract upa_manifest entries from a .upa file's static spatial JSON.
pub fn extract_manifest(json_text: &str) -> Vec<ManifestEntry> {
    let Ok(J::Obj(kvs)) = json::parse(json_text) else { return vec![]; };
    let Some((_, J::Arr(items))) = kvs.iter().find(|(k, _)| k == "upa_manifest") else { return vec![]; };
    let mut out = Vec::new();
    for it in items {
        let J::Obj(fs) = it else { continue };
        let get_s = |k: &str| fs.iter().find(|(x, _)| x == k).and_then(|(_, v)| match v { J::Str(s) => Some(json_unescape(s)), _ => None }).unwrap_or_default();
        let file = get_s("file");
        let frames = fs.iter().find(|(x, _)| x == "frames").and_then(|(_, v)| match v { J::Num(n) => n.parse::<u64>().ok(), _ => None }).unwrap_or(0);
        let channels: Vec<u16> = fs.iter().find(|(x, _)| x == "channels").and_then(|(_, v)| match v {
            J::Arr(a) => Some(a.iter().filter_map(|x| match x { J::Num(n) => n.parse::<u16>().ok(), _ => None }).collect()),
            _ => None,
        }).unwrap_or_default();
        if !file.is_empty() && !channels.is_empty() {
            out.push(ManifestEntry { file, channels, frames, role: get_s("role"), group: get_s("group"), names: vec![] });
        }
    }
    out
}

/// Decode a manifest-encoded .upa back into individual stem/render WAV files in out_dir, bit-exact.
pub fn extract_manifest_wavs(upa_path: &str, out_dir: &str, threads: usize) -> Result<Vec<(String, u16, u64)>> {
    use std::io::Write;
    use std::path::Path;
    let mut u = crate::UpaFile::open(upa_path)?;
    let sj = u.spatial_static_json()?.ok_or_else(|| crate::UpaError("no upa_manifest metadata in file".into()))?;
    let entries = extract_manifest(&sj);
    if entries.is_empty() { return err("no upa_manifest entries in file"); }
    std::fs::create_dir_all(out_dir)?;
    let sr = u.hdr.sample_rate;
    let bits = u.hdr.source_bits();
    let flt = u.hdr.format == crate::FMT_F32;
    let bps = (bits / 8) as usize;
    let nch = u.hdr.channels as usize;

    let mut writers: Vec<(std::io::BufWriter<std::fs::File>, Vec<u16>, u64, String)> = Vec::with_capacity(entries.len());
    for e in &entries {
        let rel_p = Path::new(&e.file);
        if rel_p.is_absolute() || rel_p.components().any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::RootDir | std::path::Component::Prefix(_))) {
            return err(format!("unsafe manifest output path: {}", e.file));
        }
        for &c in &e.channels {
            if c as usize >= nch { return err(format!("manifest channel {} out of range (nch={})", c, nch)); }
        }
        let out_p = Path::new(out_dir).join(rel_p);
        if let Some(par) = out_p.parent() { std::fs::create_dir_all(par)?; }
        let mut bw = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&out_p)?);
        let nf = if e.frames > 0 { e.frames } else { u.hdr.total_samples };
        crate::wav::write_header(&mut bw, e.channels.len() as u16, sr, flt, bits, nf)?;
        writers.push((bw, e.channels.clone(), nf, out_p.to_string_lossy().into_owned()));
    }

    let sel: Vec<crate::Sel> = (0..nch as u16).map(crate::Sel::Ch).collect();
    u.decode(&sel, threads, false, &mut |start, chs| {
        let n = match &chs[0] { crate::Chan::I(v) => v.len(), crate::Chan::F(v) => v.len() };
        for (bw, ch_list, nf, _) in writers.iter_mut() {
            if start >= *nf { continue; }
            let take = n.min((*nf - start) as usize);
            let nc = ch_list.len();
            let mut buf = vec![0u8; take * nc * bps];
            for (k, &c) in ch_list.iter().enumerate() {
                match &chs[c as usize] {
                    crate::Chan::I(v) => {
                        for f in 0..take {
                            let off = (f * nc + k) * bps;
                            if bits == 16 {
                                let b = ((v[f] >> 8) as i16).to_le_bytes();
                                buf[off..off + 2].copy_from_slice(&b);
                            } else {
                                let b = (v[f] as i32).to_le_bytes();
                                buf[off..off + 3].copy_from_slice(&b[..3]);
                            }
                        }
                    }
                    crate::Chan::F(v) => {
                        for f in 0..take {
                            let off = (f * nc + k) * bps;
                            buf[off..off + 4].copy_from_slice(&v[f].to_le_bytes());
                        }
                    }
                }
            }
            bw.write_all(&buf)?;
        }
        Ok(())
    })?;

    let mut summary = Vec::with_capacity(writers.len());
    for (mut bw, ch_list, nf, p) in writers {
        bw.flush()?;
        summary.push((p, ch_list.len() as u16, nf));
    }
    Ok(summary)
}
