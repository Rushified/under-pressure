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
                            tf_to_cf.insert(tf.clone(), format!("AC_{}", &tf[3..11]));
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
                Some(format!("AC_{}", &e.track_format_id[3..11]))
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
