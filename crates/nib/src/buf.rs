//! Text model: positions, selection, display-column helpers, rope editor with undo and save.
use std::{
    fs::File,
    io::{BufWriter, Write},
    path::Path,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use ropey::Rope;

use crate::doc::Doc;

/// Files up to this size can be edited (converted to a rope on first edit).
pub const EDIT_LIMIT: u64 = 64 * 1024 * 1024;
const MAX_EDIT_LINE: usize = 16384;
pub const TAB: usize = 4;
/// Undo history is trimmed (oldest first) once it holds more than this many bytes of text.
pub const UNDO_BYTES: usize = 64 * 1024 * 1024;

/// (modified time, size) of a file, used to detect changes made by other programs.
pub type Stamp = (SystemTime, u64);
pub fn stamp_of(p: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(p).ok()?;
    Some((m.modified().ok()?, m.len()))
}

#[cfg(windows)]
mod win {
    #[link(name = "kernel32")]
    extern "system" {
        pub fn ReplaceFileW(to: *const u16, from: *const u16, backup: *const u16, flags: u32, excl: *mut core::ffi::c_void, res: *mut core::ffi::c_void) -> i32;
        pub fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    }
    pub fn wide(p: &std::path::Path) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        p.as_os_str().encode_wide().chain(Some(0)).collect()
    }
}

/// Replace `to` with `from` (same folder), keeping the target's attributes where the OS supports it.
fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        if !to.exists() { return std::fs::rename(from, to); }
        let (f, t) = (win::wide(from), win::wide(to));
        unsafe {
            if win::ReplaceFileW(t.as_ptr(), f.as_ptr(), std::ptr::null(), 0x2 | 0x4, std::ptr::null_mut(), std::ptr::null_mut()) != 0 { return Ok(()); }
            let e = std::io::Error::last_os_error();
            // MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH
            if win::MoveFileExW(f.as_ptr(), t.as_ptr(), 0x1 | 0x8) != 0 { return Ok(()); }
            Err(e)
        }
    }
    #[cfg(not(windows))]
    { std::fs::rename(from, to) }
}

/// Crash-safe save: write a sibling temp file, flush it, then swap it over `path`. The temp file is removed on failure.
pub fn atomic_write(path: &Path, write: impl FnOnce(&mut BufWriter<File>) -> std::io::Result<()>) -> Result<(), String> {
    let real = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let dir = real.parent().ok_or("no parent folder")?;
    let name = real.file_name().ok_or("no file name")?.to_string_lossy();
    let tmp = dir.join(format!(".{name}.nib-tmp"));
    let run = || -> std::io::Result<()> {
        let f = File::create(&tmp)?;
        let mut w = BufWriter::with_capacity(1 << 20, f);
        write(&mut w)?;
        w.flush()?;
        w.get_ref().sync_all()?;
        drop(w);
        replace_file(&tmp, &real)
    };
    run().map_err(|e| { let _ = std::fs::remove_file(&tmp); e.to_string() })
}

pub fn atomic_write_bytes(path: &Path, data: &[u8]) -> Result<(), String> { atomic_write(path, |w| w.write_all(data)) }

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Debug)]
pub struct Pos { pub line: usize, pub col: usize }

#[derive(Clone, Copy, Default, Debug)]
pub struct Sel { pub anchor: Pos, pub head: Pos }
impl Sel {
    pub fn at(p: Pos) -> Sel { Sel { anchor: p, head: p } }
    pub fn range(&self) -> (Pos, Pos) { if self.anchor <= self.head { (self.anchor, self.head) } else { (self.head, self.anchor) } }
    pub fn is_empty(&self) -> bool { self.anchor == self.head }
}

// ---- display columns (tabs advance to the next multiple of TAB) ----
pub fn expand(s: &str) -> String {
    if !s.contains('\t') { return s.to_string(); }
    let mut o = String::with_capacity(s.len() + 8);
    let mut c = 0;
    for ch in s.chars() {
        if ch == '\t' { let n = TAB - c % TAB; for _ in 0..n { o.push(' '); } c += n; } else { o.push(ch); c += 1; }
    }
    o
}
pub fn disp_col(s: &str, col: usize) -> usize {
    let mut c = 0;
    for ch in s.chars().take(col) { if ch == '\t' { c += TAB - c % TAB; } else { c += 1; } }
    c
}
pub fn disp_width(s: &str) -> usize { disp_col(s, usize::MAX) }
/// Character column nearest to display column `d` (fractional cells).
pub fn col_at(s: &str, d: f32) -> usize {
    let mut c = 0usize;
    for (i, ch) in s.chars().enumerate() {
        let w = if ch == '\t' { TAB - c % TAB } else { 1 };
        if d < c as f32 + w as f32 / 2.0 { return i; }
        c += w;
    }
    s.chars().count()
}

fn is_word(c: char) -> bool { c.is_alphanumeric() || c == '_' }
/// Column of the previous word start (<= col).
pub fn word_left(s: &str, col: usize) -> usize {
    let v: Vec<char> = s.chars().collect();
    let mut i = col.min(v.len());
    while i > 0 && !is_word(v[i - 1]) && !v[i - 1].is_whitespace() { i -= 1; if i == 0 || is_word(v[i - 1]) { break; } }
    while i > 0 && v[i - 1].is_whitespace() { i -= 1; }
    if i > 0 && is_word(v[i - 1]) { while i > 0 && is_word(v[i - 1]) { i -= 1; } }
    i
}
pub fn word_right(s: &str, col: usize) -> usize {
    let v: Vec<char> = s.chars().collect();
    let mut i = col.min(v.len());
    if i < v.len() && is_word(v[i]) { while i < v.len() && is_word(v[i]) { i += 1; } }
    else if i < v.len() && !v[i].is_whitespace() { while i < v.len() && !is_word(v[i]) && !v[i].is_whitespace() { i += 1; } }
    while i < v.len() && v[i].is_whitespace() { i += 1; }
    i
}
/// (start, end) columns of the word (or run of same-class chars) around `col`.
pub fn word_at(s: &str, col: usize) -> (usize, usize) {
    let v: Vec<char> = s.chars().collect();
    if v.is_empty() { return (0, 0); }
    let i = col.min(v.len() - 1);
    let class = |c: char| if is_word(c) { 0 } else if c.is_whitespace() { 1 } else { 2 };
    let k = class(v[i]);
    let (mut a, mut b) = (i, i + 1);
    while a > 0 && class(v[a - 1]) == k { a -= 1; }
    while b < v.len() && class(v[b]) == k { b += 1; }
    (a, b)
}

// ---- snapshot used by render closures ----
#[derive(Clone)]
pub enum Snap { Map(Arc<Doc>), Rope(Rope) }
impl Snap {
    pub fn lines(&self, range: std::ops::Range<usize>) -> Vec<(usize, String)> {
        match self {
            Snap::Map(d) => d.lines_off(range),
            Snap::Rope(r) => range.map(|i| rope_line(r, i)).collect(),
        }
    }
}
fn rope_line(r: &Rope, i: usize) -> (usize, String) {
    if i >= r.len_lines() { return (r.len_bytes(), String::new()); }
    let l = r.line(i);
    let mut n = l.len_chars();
    if n > 0 && l.char(n - 1) == '\n' { n -= 1; }
    let n = n.min(MAX_EDIT_LINE);
    (r.line_to_byte(i), l.slice(..n).to_string())
}

pub enum Buf { Map(Arc<Doc>), Edit(Editor), Err(String) }

impl Buf {
    pub fn snap(&self) -> Option<Snap> {
        match self { Buf::Map(d) => Some(Snap::Map(d.clone())), Buf::Edit(e) => Some(Snap::Rope(e.rope.clone())), Buf::Err(_) => None }
    }
    pub fn line_count(&self) -> usize {
        match self { Buf::Map(d) => d.line_count(), Buf::Edit(e) => e.rope.len_lines(), Buf::Err(_) => 0 }
    }
    pub fn line_text(&self, line: usize) -> String {
        self.snap().map(|s| s.lines(line..line + 1).pop().map(|x| x.1).unwrap_or_default()).unwrap_or_default()
    }
    pub fn line_len(&self, line: usize) -> usize {
        match self { Buf::Edit(e) => e.line_len(line), _ => self.line_text(line).chars().count() }
    }
    /// Whole line (not clipped to the render limit) for editable buffers; clipped text otherwise.
    pub fn line_full(&self, line: usize) -> String {
        match self {
            Buf::Edit(e) if line < e.rope.len_lines() => { let n = e.line_len(line); e.rope.line(line).slice(..n).to_string() }
            _ => self.line_text(line),
        }
    }
    pub fn pos_to_byte(&self, p: Pos) -> usize {
        match self {
            Buf::Map(d) => d.pos_to_byte(p.line, p.col),
            Buf::Edit(e) => e.rope.char_to_byte(e.idx(p)),
            Buf::Err(_) => 0,
        }
    }
    pub fn byte_to_pos(&self, b: usize) -> Pos {
        match self {
            Buf::Map(d) => {
                let (line, start) = d.line_of_offset(b);
                let col = d.bytes()[start..b.min(d.bytes().len())].iter().filter(|&&x| (x & 0xC0) != 0x80).count();
                Pos { line, col }
            }
            Buf::Edit(e) => e.pos(e.rope.byte_to_char(b.min(e.rope.len_bytes()))),
            Buf::Err(_) => Pos::default(),
        }
    }
    /// Text between two positions (None when too large to copy).
    pub fn text_range(&self, a: Pos, b: Pos) -> Option<String> {
        match self {
            Buf::Edit(e) => Some(e.slice(e.idx(a), e.idx(b))),
            Buf::Map(d) => {
                let (s, e) = (self.pos_to_byte(a), self.pos_to_byte(b));
                if e.saturating_sub(s) > 128 * 1024 * 1024 { return None; }
                Some(String::from_utf8_lossy(&d.bytes()[s..e]).into_owned())
            }
            Buf::Err(_) => None,
        }
    }
    pub fn last_pos(&self) -> Pos {
        let l = self.line_count().saturating_sub(1);
        Pos { line: l, col: self.line_len(l) }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Enc { Utf8, Utf8Bom, Utf16Le, Utf16Be }
impl Enc {
    pub fn label(self) -> &'static str {
        match self { Enc::Utf8 => "UTF-8", Enc::Utf8Bom => "UTF-8 BOM", Enc::Utf16Le => "UTF-16 LE", Enc::Utf16Be => "UTF-16 BE" }
    }
}

fn ebytes(e: &Edit) -> usize { e.removed.len() + e.inserted.len() }

struct Edit { at: usize, removed: String, inserted: String, before: (usize, usize), after: (usize, usize) }

pub struct Editor {
    pub rope: Rope,
    pub crlf: bool,
    pub enc: Enc,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    undo_bytes: usize,
    undo_cap: usize,
    saved_len: usize,
    /// Disk state this text was read from / last written to.
    pub stamp: Option<Stamp>,
    /// Line endings were mixed on load; save normalises them (reported once).
    pub mixed: bool,
    last: Option<Instant>,
    pub version: u64,
}

impl Editor {
    /// Decode and normalise line endings to LF. Err when the bytes are not text we can round-trip.
    pub fn from_bytes(b: &[u8]) -> Result<Editor, String> {
        let (enc, body) = if b.starts_with(&[0xEF, 0xBB, 0xBF]) { (Enc::Utf8Bom, &b[3..]) }
            else if b.starts_with(&[0xFF, 0xFE]) { (Enc::Utf16Le, &b[2..]) }
            else if b.starts_with(&[0xFE, 0xFF]) { (Enc::Utf16Be, &b[2..]) }
            else { (Enc::Utf8, b) };
        if matches!(enc, Enc::Utf16Le | Enc::Utf16Be) && body.len() % 2 != 0 { return Err("truncated UTF-16 (odd byte count)".into()); }
        let text: String = match enc {
            Enc::Utf16Le | Enc::Utf16Be => {
                let u: Vec<u16> = body.chunks_exact(2).map(|c| if enc == Enc::Utf16Le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) }).collect();
                String::from_utf16(&u).map_err(|_| "invalid UTF-16".to_string())?
            }
            _ => std::str::from_utf8(body).map_err(|_| "not valid UTF-8".to_string())?.to_string(),
        };
        let n_crlf = text.matches("\r\n").count();
        let n_lf = text.matches('\n').count() - n_crlf;
        let crlf = n_crlf > n_lf;
        let text = if n_crlf > 0 { text.replace("\r\n", "\n") } else { text };
        let mixed = n_crlf > 0 && n_lf > 0;
        Ok(Editor { rope: Rope::from_str(&text), crlf, enc, undo: vec![], redo: vec![], undo_bytes: 0, undo_cap: UNDO_BYTES, stamp: None, mixed, saved_len: 0, last: None, version: 0 })
    }

    /// True when the file on disk differs from what we read or wrote last.
    pub fn changed_on_disk(&self, path: &Path) -> bool {
        match (self.stamp, stamp_of(path)) { (Some(a), Some(b)) => a != b, _ => false }
    }
    #[cfg(test)]
    pub fn set_undo_cap(&mut self, n: usize) { self.undo_cap = n; }
    pub fn undo_bytes(&self) -> usize { self.undo_bytes }
    pub fn undo_len(&self) -> usize { self.undo.len() }

    pub fn dirty(&self) -> bool { self.undo.len() != self.saved_len }
    /// Read-only copy for a second pane showing the same file: shares the rope (O(1)), no undo history, never dirty.
    pub fn mirror(&self) -> Editor {
        Editor { rope: self.rope.clone(), crlf: self.crlf, enc: self.enc, undo: vec![], redo: vec![], undo_bytes: 0, undo_cap: self.undo_cap, stamp: self.stamp, mixed: false, saved_len: 0, last: None, version: self.version }
    }
    pub fn line_len(&self, line: usize) -> usize {
        if line >= self.rope.len_lines() { return 0; }
        let l = self.rope.line(line);
        let n = l.len_chars();
        if n > 0 && l.char(n - 1) == '\n' { n - 1 } else { n }
    }
    pub fn idx(&self, p: Pos) -> usize {
        let line = p.line.min(self.rope.len_lines() - 1);
        self.rope.line_to_char(line) + p.col.min(self.line_len(line))
    }
    pub fn pos(&self, idx: usize) -> Pos {
        let idx = idx.min(self.rope.len_chars());
        let line = self.rope.char_to_line(idx);
        Pos { line, col: idx - self.rope.line_to_char(line) }
    }
    pub fn slice(&self, a: usize, b: usize) -> String { self.rope.slice(a..b).to_string() }

    /// Replace chars [a,b) with `text`; returns the char index after the inserted text.
    pub fn replace(&mut self, a: usize, b: usize, text: &str, before: (usize, usize), coalesce: bool) -> usize {
        let removed = if b > a { self.rope.slice(a..b).to_string() } else { String::new() };
        if b > a { self.rope.remove(a..b); }
        if !text.is_empty() { self.rope.insert(a, text); }
        let n = text.chars().count();
        let end = a + n;
        self.version += 1;
        self.redo.clear();
        let now = Instant::now();
        let merge = coalesce && removed.is_empty() && self.undo.len() > 0 && self.undo.len() != self.saved_len
            && self.last.map(|t| now.duration_since(t) < Duration::from_millis(1000)).unwrap_or(false)
            && self.undo.last().map(|e| e.removed.is_empty() && e.at + e.inserted.chars().count() == a).unwrap_or(false);
        if merge {
            let e = self.undo.last_mut().unwrap();
            e.inserted.push_str(text);
            e.after = (end, end);
            self.undo_bytes += text.len();
        } else {
            if self.saved_len > self.undo.len() { self.saved_len = usize::MAX; }
            let e = Edit { at: a, removed, inserted: text.to_string(), before, after: (end, end) };
            self.undo_bytes += ebytes(&e);
            self.undo.push(e);
            self.trim_undo();
        }
        self.last = Some(now);
        end
    }

    /// Drop the oldest undo steps while over the entry or byte cap (the newest step is always kept).
    fn trim_undo(&mut self) {
        let (mut k, mut bytes) = (0usize, self.undo_bytes);
        while self.undo.len() - k > 1 && (self.undo.len() - k > 5000 || bytes > self.undo_cap) {
            bytes -= ebytes(&self.undo[k]);
            k += 1;
        }
        if k == 0 { return; }
        self.undo.drain(..k);
        self.undo_bytes = bytes;
        self.saved_len = if self.saved_len == usize::MAX || self.saved_len < k { usize::MAX } else { self.saved_len - k };
    }

    pub fn undo(&mut self) -> Option<(usize, usize)> {
        let e = self.undo.pop()?;
        self.undo_bytes -= ebytes(&e);
        let n = e.inserted.chars().count();
        if n > 0 { self.rope.remove(e.at..e.at + n); }
        if !e.removed.is_empty() { self.rope.insert(e.at, &e.removed); }
        let sel = e.before;
        self.redo.push(e);
        self.last = None;
        self.version += 1;
        Some(sel)
    }
    pub fn redo(&mut self) -> Option<(usize, usize)> {
        let e = self.redo.pop()?;
        self.undo_bytes += ebytes(&e);
        let n = e.removed.chars().count();
        if n > 0 { self.rope.remove(e.at..e.at + n); }
        if !e.inserted.is_empty() { self.rope.insert(e.at, &e.inserted); }
        let sel = e.after;
        self.undo.push(e);
        self.last = None;
        self.version += 1;
        Some(sel)
    }
    pub fn after_idx(&self, sel: (usize, usize)) -> (usize, usize) {
        let m = self.rope.len_chars();
        (sel.0.min(m), sel.1.min(m))
    }

    /// Replace the whole text with `new`, recorded as one undo step covering only the changed span.
    pub fn replace_whole(&mut self, old: &str, new: &str, before: (usize, usize)) {
        let pre = old.chars().zip(new.chars()).take_while(|(a, b)| a == b).count();
        let (oc, nc) = (old.chars().count(), new.chars().count());
        let max_suf = oc.min(nc) - pre;
        let suf = old.chars().rev().zip(new.chars().rev()).take(max_suf).take_while(|(a, b)| a == b).count();
        let ins: String = new.chars().skip(pre).take(nc - pre - suf).collect();
        self.replace(pre, oc - suf, &ins, before, false);
    }

    /// Write atomically to `path` in the original encoding and line endings; marks the buffer clean.
    pub fn save(&mut self, path: &Path) -> Result<(), String> {
        let io = |e: std::io::Error| e;
        let (enc, crlf, rope) = (self.enc, self.crlf, &self.rope);
        atomic_write(path, |w| {
            match enc {
                Enc::Utf8Bom => w.write_all(&[0xEF, 0xBB, 0xBF])?,
                Enc::Utf16Le => w.write_all(&[0xFF, 0xFE])?,
                Enc::Utf16Be => w.write_all(&[0xFE, 0xFF])?,
                Enc::Utf8 => {}
            }
            for chunk in rope.chunks() {
                let c2;
                let s = if crlf && chunk.contains('\n') { c2 = chunk.replace('\n', "\r\n"); c2.as_str() } else { chunk };
                match enc {
                    Enc::Utf8 | Enc::Utf8Bom => w.write_all(s.as_bytes()).map_err(io)?,
                    Enc::Utf16Le => { for u in s.encode_utf16() { w.write_all(&u.to_le_bytes())?; } }
                    Enc::Utf16Be => { for u in s.encode_utf16() { w.write_all(&u.to_be_bytes())?; } }
                }
            }
            Ok(())
        })?;
        self.stamp = stamp_of(path);
        self.saved_len = self.undo.len();
        self.last = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(n: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("nib-test-{n}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn roundtrip(name: &str, bytes: &[u8], edit: &str) -> Vec<u8> {
        let d = tmpdir(name);
        let p = d.join("f.txt");
        std::fs::write(&p, bytes).unwrap();
        let mut e = Editor::from_bytes(bytes).unwrap();
        e.replace(0, 0, edit, (0, 0), false);
        e.save(&p).unwrap();
        let left: Vec<_> = std::fs::read_dir(&d).unwrap().map(|x| x.unwrap().file_name()).collect();
        assert_eq!(left.len(), 1, "temp file left behind: {left:?}");
        let out = std::fs::read(&p).unwrap();
        let _ = std::fs::remove_dir_all(&d);
        out
    }

    #[test]
    fn atomic_save_keeps_crlf() {
        assert_eq!(roundtrip("crlf", b"a\r\nb\r\n", "x"), b"xa\r\nb\r\n");
    }
    #[test]
    fn atomic_save_keeps_bom() {
        assert_eq!(roundtrip("bom", b"\xEF\xBB\xBFhi\n", "x"), b"\xEF\xBB\xBFxhi\n");
    }
    #[test]
    fn atomic_save_keeps_utf16() {
        let le: Vec<u8> = [0xFF, 0xFE].into_iter().chain("a\r\nb".encode_utf16().flat_map(|u| u.to_le_bytes())).collect();
        let want: Vec<u8> = [0xFF, 0xFE].into_iter().chain("xa\r\nb".encode_utf16().flat_map(|u| u.to_le_bytes())).collect();
        assert_eq!(roundtrip("u16le", &le, "x"), want);
        let be: Vec<u8> = [0xFE, 0xFF].into_iter().chain("a\nb".encode_utf16().flat_map(|u| u.to_be_bytes())).collect();
        let want: Vec<u8> = [0xFE, 0xFF].into_iter().chain("xa\nb".encode_utf16().flat_map(|u| u.to_be_bytes())).collect();
        assert_eq!(roundtrip("u16be", &be, "x"), want);
    }
    #[test]
    fn odd_utf16_rejected_and_mixed_flagged() {
        assert!(Editor::from_bytes(&[0xFF, 0xFE, b'a', 0, b'b']).is_err());
        assert!(Editor::from_bytes(b"a\r\nb\nc\n").unwrap().mixed);
        assert!(!Editor::from_bytes(b"a\nb\n").unwrap().mixed);
    }
    #[test]
    fn failed_save_leaves_original_and_no_temp() {
        let d = tmpdir("fail");
        let p = d.join("f.txt");
        std::fs::write(&p, b"orig").unwrap();
        let r = atomic_write(&p, |w| { w.write_all(b"par")?; Err(std::io::Error::new(std::io::ErrorKind::Other, "boom")) });
        assert!(r.is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"orig");
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }
    #[test]
    fn external_change_detected() {
        let d = tmpdir("ext");
        let p = d.join("f.txt");
        std::fs::write(&p, b"one\n").unwrap();
        let mut e = Editor::from_bytes(b"one\n").unwrap();
        e.stamp = stamp_of(&p);
        assert!(!e.changed_on_disk(&p));
        std::fs::write(&p, b"changed elsewhere\n").unwrap();
        assert!(e.changed_on_disk(&p));
        e.save(&p).unwrap();
        assert!(!e.changed_on_disk(&p), "our own save must refresh the stamp");
        let _ = std::fs::remove_dir_all(&d);
    }
    #[test]
    fn undo_is_capped_by_bytes() {
        let mut e = Editor::from_bytes(b"").unwrap();
        e.set_undo_cap(1000);
        for i in 0..100 { let at = e.rope.len_chars(); e.replace(at, at, &"x".repeat(100), (0, 0), false); let _ = i; }
        assert!(e.undo_bytes() <= 1000 + 100, "bytes {}", e.undo_bytes());
        assert!(e.undo_len() < 100 && e.undo_len() >= 1);
        assert!(e.dirty());
        // undo everything that is left; accounting returns to zero
        while e.undo().is_some() {}
        assert_eq!(e.undo_bytes(), 0);
        // a single oversized edit is still undoable
        e.replace(0, 0, &"y".repeat(5000), (0, 0), false);
        assert_eq!(e.undo_len(), 1);
        assert!(e.undo().is_some());
    }
}
