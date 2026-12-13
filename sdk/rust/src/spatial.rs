//! Level 3 spatial scene: static bed speakers + objects with per-metadata-frame automation series.
use crate::Result;
use underpressure::json::{self, J};

#[derive(Clone, Debug)]
pub struct BedSpeaker { pub channel: u16, pub name: String, pub azimuth: f64, pub elevation: f64, pub lfe: bool }

#[derive(Clone, Debug)]
pub struct Object {
    pub channel: u16, pub id: i64, pub name: String,
    /// Every numeric series of the object (e.g. azimuth_deg, elevation_deg, distance_m, gain_linear), one value per metadata frame.
    pub series: Vec<(String, Vec<f64>)>,
}
impl Object {
    pub fn series(&self, key: &str) -> Option<&[f64]> { self.series.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_slice()) }
}

#[derive(Clone, Debug)]
pub struct Scene { pub metadata_rate_hz: f64, pub bed: Vec<BedSpeaker>, pub objects: Vec<Object> }

/// Object position at one instant.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Position { pub azimuth_deg: f32, pub elevation_deg: f32, pub distance_m: f32, pub gain: f32 }

impl Scene {
    pub fn parse(text: &str) -> Result<Scene> {
        let root = json::parse(text)?;
        let num = |j: Option<&J>| j.and_then(|x| x.as_f64());
        let st = |j: Option<&J>| match j { Some(J::Str(s)) => s.clone(), _ => String::new() };
        let metadata_rate_hz = num(root.get("metadata_frame_rate_hz")).unwrap_or(0.0);
        let mut bed = vec![]; let mut objects = vec![];
        if let Some(J::Arr(b)) = root.get("bed") { for e in b { if let Some(c) = num(e.get("channel")) {
            bed.push(BedSpeaker { channel: c as u16, name: st(e.get("name")), azimuth: num(e.get("azimuth")).unwrap_or(0.0),
                elevation: num(e.get("elevation")).unwrap_or(0.0), lfe: matches!(e.get("lfe"), Some(J::Bool(true))) }); } } }
        if let Some(J::Arr(o)) = root.get("objects") { for e in o { if let (Some(c), J::Obj(kv)) = (num(e.get("channel")), e) {
            let series = kv.iter().filter_map(|(k, v)| match v { J::Arr(a) if !a.is_empty() && a.iter().all(|x| matches!(x, J::Num(_))) =>
                Some((k.clone(), a.iter().filter_map(|x| x.as_f64()).collect())), _ => None }).collect();
            objects.push(Object { channel: c as u16, id: num(e.get("id")).unwrap_or(-1.0) as i64, name: st(e.get("name")), series });
        } } }
        Ok(Scene { metadata_rate_hz, bed, objects })
    }
    /// Metadata frame index for a time in seconds (clamped per series).
    pub fn frame_at(&self, secs: f64) -> usize { if self.metadata_rate_hz > 0.0 { (secs.max(0.0) * self.metadata_rate_hz) as usize } else { 0 } }
    /// Position of object `i` at `secs` (missing series default to 0 deg / 1 m / gain 1).
    pub fn position(&self, i: usize, secs: f64) -> Position {
        let o = &self.objects[i]; let f = self.frame_at(secs);
        let at = |k: &str, d: f64| o.series(k).filter(|v| !v.is_empty()).map(|v| v[f.min(v.len() - 1)]).unwrap_or(d) as f32;
        Position { azimuth_deg: at("azimuth_deg", 0.0), elevation_deg: at("elevation_deg", 0.0), distance_m: at("distance_m", 1.0), gain: at("gain_linear", 1.0) }
    }
}
