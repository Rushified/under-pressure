//! Minimal JSON parser/serializer that keeps number and string tokens as raw text (exact round trips).
use crate::{err, Result, UpaError};
#[derive(Clone, Debug, PartialEq)]
pub enum J { Null, Bool(bool), Num(String), Str(String), Arr(Vec<J>), Obj(Vec<(String, J)>) }
impl J {
    pub fn get(&self, k: &str) -> Option<&J> { if let J::Obj(v) = self { v.iter().find(|(kk, _)| kk == k).map(|(_, x)| x) } else { None } }
    pub fn get_mut(&mut self, k: &str) -> Option<&mut J> { if let J::Obj(v) = self { v.iter_mut().find(|(kk, _)| kk == k).map(|(_, x)| x) } else { None } }
    pub fn as_f64(&self) -> Option<f64> { if let J::Num(s) = self { s.parse().ok() } else { None } }
}
pub fn parse(s: &str) -> Result<J> { let mut p = P { s: s.as_bytes(), i: 0 }; let v = p.val(0)?; p.ws(); if p.i != p.s.len() { return err("json: trailing data"); } Ok(v) }
struct P<'a> { s: &'a [u8], i: usize }
impl<'a> P<'a> {
    fn ws(&mut self) { while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\n' | b'\r' | b'\t') { self.i += 1; } }
    fn peek(&self) -> Result<u8> { self.s.get(self.i).copied().ok_or_else(|| UpaError("json: eof".into())) }
    fn val(&mut self, depth: usize) -> Result<J> {
        if depth > 256 { return err("json: too deep"); }
        self.ws();
        match self.peek()? {
            b'{' => { self.i += 1; let mut v = Vec::new(); self.ws(); if self.peek()? == b'}' { self.i += 1; return Ok(J::Obj(v)); }
                loop { self.ws(); if self.peek()? != b'"' { return err("json: key"); } let k = self.string()?; self.ws();
                    if self.peek()? != b':' { return err("json: colon"); } self.i += 1; let x = self.val(depth + 1)?; v.push((k, x)); self.ws();
                    match self.peek()? { b',' => self.i += 1, b'}' => { self.i += 1; return Ok(J::Obj(v)); } _ => return err("json: object separator") } } }
            b'[' => { self.i += 1; let mut v = Vec::new(); self.ws(); if self.peek()? == b']' { self.i += 1; return Ok(J::Arr(v)); }
                loop { v.push(self.val(depth + 1)?); self.ws(); match self.peek()? { b',' => self.i += 1, b']' => { self.i += 1; return Ok(J::Arr(v)); } _ => return err("json: array separator") } } }
            b'"' => Ok(J::Str(self.string()?)),
            b't' => self.lit("true", J::Bool(true)), b'f' => self.lit("false", J::Bool(false)), b'n' => self.lit("null", J::Null),
            _ => { let st = self.i; while self.i < self.s.len() && matches!(self.s[self.i], b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E') { self.i += 1; }
                if st == self.i { return err("json: unexpected character"); } Ok(J::Num(String::from_utf8_lossy(&self.s[st..self.i]).into_owned())) }
        }
    }
    fn lit(&mut self, w: &str, v: J) -> Result<J> { if self.s[self.i..].starts_with(w.as_bytes()) { self.i += w.len(); Ok(v) } else { err("json: literal") } }
    fn string(&mut self) -> Result<String> {
        self.i += 1; let st = self.i;
        loop { let c = self.peek()?; if c == b'\\' { self.i += 2; continue; } if c == b'"' { break; } self.i += 1; }
        let r = std::str::from_utf8(&self.s[st..self.i]).map_err(|_| UpaError("json: utf8".into()))?.to_string(); self.i += 1; Ok(r)
    }
}
pub fn write(j: &J, o: &mut String) {
    match j {
        J::Null => o.push_str("null"), J::Bool(b) => o.push_str(if *b { "true" } else { "false" }), J::Num(s) => o.push_str(s),
        J::Str(s) => { o.push('"'); o.push_str(s); o.push('"'); }
        J::Arr(v) => { o.push('['); for (i, x) in v.iter().enumerate() { if i > 0 { o.push(','); } write(x, o); } o.push(']'); }
        J::Obj(v) => { o.push('{'); for (i, (k, x)) in v.iter().enumerate() { if i > 0 { o.push(','); } o.push('"'); o.push_str(k); o.push_str("\":"); write(x, o); } o.push('}'); }
    }
}
