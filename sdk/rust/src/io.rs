//! Random-access byte sources. Every byte the SDK needs is fetched with `read_at(offset, buf)`,
//! so a source can be a local file, a memory buffer, or an HTTP client issuing `Range: bytes=a-b` requests.
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};

/// A random-access, sized byte source.
pub trait RangeSource {
    /// Total size of the .upa in bytes.
    fn size(&self) -> u64;
    /// Fill `buf` with the bytes at `[off, off + buf.len())`. Must read exactly `buf.len()` bytes or fail.
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> io::Result<()>;
}

/// A local file.
pub struct FileSource { f: File, len: u64 }
impl FileSource {
    pub fn open(path: impl AsRef<std::path::Path>) -> io::Result<Self> { let f = File::open(path)?; let len = f.metadata()?.len(); Ok(FileSource { f, len }) }
}
impl RangeSource for FileSource {
    fn size(&self) -> u64 { self.len }
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> io::Result<()> { self.f.seek(SeekFrom::Start(off))?; self.f.read_exact(buf) }
}

/// An in-memory .upa (anything that derefs to bytes).
pub struct MemSource<T: AsRef<[u8]>>(pub T);
impl<T: AsRef<[u8]>> RangeSource for MemSource<T> {
    fn size(&self) -> u64 { self.0.as_ref().len() as u64 }
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> io::Result<()> {
        let b = self.0.as_ref(); let a = usize::try_from(off).map_err(|_| io::ErrorKind::UnexpectedEof)?;
        let e = a.checked_add(buf.len()).filter(|e| *e <= b.len()).ok_or(io::ErrorKind::UnexpectedEof)?;
        buf.copy_from_slice(&b[a..e]); Ok(())
    }
}

/// Adapter for any closure, e.g. an HTTP Range client:
/// `FnSource::new(len, |off, buf| http_get_range(url, off, off + buf.len() as u64 - 1, buf))`.
pub struct FnSource<F: FnMut(u64, &mut [u8]) -> io::Result<()>> { len: u64, f: F }
impl<F: FnMut(u64, &mut [u8]) -> io::Result<()>> FnSource<F> { pub fn new(len: u64, f: F) -> Self { FnSource { len, f } } }
impl<F: FnMut(u64, &mut [u8]) -> io::Result<()>> RangeSource for FnSource<F> {
    fn size(&self) -> u64 { self.len }
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> io::Result<()> { (self.f)(off, buf) }
}
impl<S: RangeSource + ?Sized> RangeSource for Box<S> {
    fn size(&self) -> u64 { (**self).size() }
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> io::Result<()> { (**self).read_at(off, buf) }
}
