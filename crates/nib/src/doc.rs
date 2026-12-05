//! Read-only memory-mapped document with a sparse, parallel line-checkpoint index.
use std::{fs::File, io::Read, path::Path, sync::OnceLock};

use memmap2::Mmap;
use rayon::prelude::*;

/// Lines longer than this are clipped when rendered.
pub const MAX_LINE: usize = 16384;
/// Files up to this size are indexed synchronously on open.
pub const SYNC_INDEX_LIMIT: u64 = 64 * 1024 * 1024;
/// Files below this are read into memory (no lingering file mapping); larger ones are mapped.
pub const MAP_MIN: u64 = 16 * 1024 * 1024;
const CHUNK: usize = 8 * 1024 * 1024;
const STRIDE: usize = 1024;

pub struct Index {
    pub lines: usize,
    /// (line number, byte offset of that line start), sorted by line number; first = (0,0).
    cps: Vec<(u64, u64)>,
}

pub struct Doc {
    pub size: u64,
    map: Data,
    pub index: OnceLock<Index>,
    pub crlf: bool,
    pub stamp: Option<(std::time::SystemTime, u64)>,
    est_lines: usize,
}

enum Data { Mem(Vec<u8>), Map(Mmap) }

fn bytes_of(d: &Data) -> &[u8] { match d { Data::Mem(v) => v, Data::Map(m) => m } }

impl Doc {
    pub fn open(path: &Path) -> Result<Doc, String> {
        let f = File::open(path).map_err(|e| e.to_string())?;
        let md = f.metadata().map_err(|e| e.to_string())?;
        let size = md.len();
        let stamp = md.modified().ok().map(|t| (t, size));
        // Zero-length files cannot be mapped on Windows.
        let map = if size < MAP_MIN {
            let mut v = Vec::with_capacity(size as usize);
            f.take(MAP_MIN).read_to_end(&mut v).map_err(|e| e.to_string())?;
            Data::Mem(v)
        } else { Data::Map(unsafe { Mmap::map(&f) }.map_err(|e| e.to_string())?) };
        let b = bytes_of(&map);
        let head = &b[..b.len().min(256 * 1024)];
        let nl = memchr::memchr_iter(b'\n', head).count().max(1);
        let est_lines = (size as usize / (head.len().max(1) / nl).max(1)) + 1;
        let crlf = memchr::memchr(b'\n', head).map(|i| i > 0 && head[i - 1] == b'\r').unwrap_or(false);
        let doc = Doc { size, map, index: OnceLock::new(), crlf, stamp, est_lines };
        if size <= SYNC_INDEX_LIMIT { doc.build(); }
        Ok(doc)
    }

    pub fn bytes(&self) -> &[u8] { bytes_of(&self.map) }

    /// Build the index (idempotent). Parallel over 8 MB chunks.
    pub fn build(&self) {
        if self.index.get().is_some() { return; }
        let _ = self.index.set(build_index(self.bytes()));
    }

    pub fn ready(&self) -> bool { self.index.get().is_some() }

    /// Exact line count once indexed, otherwise an estimate.
    pub fn line_count(&self) -> usize { self.index.get().map(|i| i.lines).unwrap_or(self.est_lines) }

    pub fn line_start(&self, n: usize) -> Option<usize> {
        let b = self.bytes();
        let (mut l, mut off) = match self.index.get() {
            Some(ix) => {
                if n >= ix.lines.max(1) { return None; }
                let k = ix.cps.partition_point(|c| c.0 <= n as u64).saturating_sub(1);
                (ix.cps[k].0 as usize, ix.cps[k].1 as usize)
            }
            None => { if n > 5000 { return None; } (0, 0) }
        };
        while l < n {
            off += memchr::memchr(b'\n', &b[off..])? + 1;
            l += 1;
        }
        Some(off)
    }

    /// (start byte offset, raw text) of lines in `range` (lossy UTF-8, CR/LF trimmed, clipped, tabs kept).
    pub fn lines_off(&self, range: std::ops::Range<usize>) -> Vec<(usize, String)> {
        let b = self.bytes();
        let mut out = Vec::with_capacity(range.len());
        let mut off = self.line_start(range.start);
        let n = range.len();
        for k in 0..n {
            let Some(o) = off else { out.push((b.len(), String::new())); continue };
            if o > b.len() { off = None; out.push((b.len(), String::new())); continue; }
            // Only look MAX_LINE (+ CRLF slack) ahead for the end of the line: a huge single line must not be rescanned every frame.
            let win = (o + MAX_LINE + 4).min(b.len());
            let (end, next) = match memchr::memchr(b'\n', &b[o..win]) {
                Some(i) => (o + i, o + i + 1),
                None if win == b.len() => (b.len(), b.len() + 1),
                None => {
                    // Line continues past the window: the clipped text is shown; find the real end only if another line follows.
                    let next = if k + 1 < n { memchr::memchr(b'\n', &b[win..]).map(|i| win + i + 1).unwrap_or(b.len() + 1) } else { b.len() + 1 };
                    (win, next)
                }
            };
            off = Some(next);
            let mut line = &b[o..end];
            if line.last() == Some(&b'\r') { line = &line[..line.len() - 1]; }
            out.push((o, render(line)));
        }
        out
    }

    /// (line number, line start offset) containing byte offset `off`.
    pub fn line_of_offset(&self, off: usize) -> (usize, usize) {
        let b = self.bytes();
        let off = off.min(b.len());
        let (mut l, mut o) = match self.index.get() {
            Some(ix) => { let k = ix.cps.partition_point(|c| c.1 as usize <= off).saturating_sub(1); (ix.cps[k].0 as usize, ix.cps[k].1 as usize) }
            None => (0, 0),
        };
        let mut start = o;
        for i in memchr::memchr_iter(b'\n', &b[o..off]) { l += 1; start = o + i + 1; }
        o = start;
        (l, o)
    }

    /// Byte offset of (line, char column).
    pub fn pos_to_byte(&self, line: usize, col: usize) -> usize {
        let b = self.bytes();
        let Some(s) = self.line_start(line) else { return b.len() };
        let mut i = s; let mut n = 0;
        while i < b.len() && b[i] != b'\n' && n < col {
            i += 1;
            while i < b.len() && (b[i] & 0xC0) == 0x80 { i += 1; }
            n += 1;
        }
        i
    }
}

fn render(mut line: &[u8]) -> String {
    let mut clipped = false;
    if line.len() > MAX_LINE {
        let mut e = MAX_LINE;
        while e > 0 && (line[e] & 0xC0) == 0x80 { e -= 1; } // back to a char boundary
        line = &line[..e];
        clipped = true;
    }
    let s = String::from_utf8_lossy(line);
    let mut s = s.into_owned();
    if clipped { s.push('…'); }
    s
}

fn build_index(b: &[u8]) -> Index {
    // Per chunk: newline count + (local newline ordinal, offset of the following line) every STRIDE newlines.
    let parts: Vec<(usize, Vec<(u64, u64)>)> = (0..b.len()).step_by(CHUNK).collect::<Vec<_>>().par_iter().map(|&s| {
        let e = (s + CHUNK).min(b.len());
        let mut n = 0usize;
        let mut v = Vec::new();
        for i in memchr::memchr_iter(b'\n', &b[s..e]) {
            n += 1;
            if n % STRIDE == 0 { v.push((n as u64, (s + i + 1) as u64)); }
        }
        (n, v)
    }).collect();
    let mut cps = vec![(0u64, 0u64)];
    let mut base = 0usize;
    for (n, v) in parts {
        cps.extend(v.into_iter().map(|(k, off)| (base as u64 + k, off)));
        base += n;
    }
    let lines = if b.is_empty() { 1 } else if b[b.len() - 1] == b'\n' { base } else { base + 1 };
    Index { lines: lines.max(1), cps }
}
