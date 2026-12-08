//! In-file (parallel over mmap chunks) and in-folder search, replace helpers.
use std::{
    fs::File,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

use rayon::prelude::*;
use regex::bytes::{Regex, RegexBuilder};

pub const MAX_MATCHES: usize = 2_000_000;
const CHUNK: usize = 4 * 1024 * 1024;
pub const MAX_HITS: usize = 5000;

#[derive(Clone, Copy, Default, PartialEq)]
pub struct Opts { pub case: bool, pub word: bool, pub regex: bool, pub preserve: bool }

pub fn build(q: &str, o: &Opts) -> Result<Regex, String> {
    if q.is_empty() { return Err(String::new()); }
    let mut p = if o.regex { q.to_string() } else { regex::escape(q) };
    if o.word { p = format!(r"\b(?:{p})\b"); }
    RegexBuilder::new(&p).case_insensitive(!o.case).multi_line(true).crlf(true).size_limit(64 << 20).build().map_err(|e| {
        let s = e.to_string();
        s.lines().last().unwrap_or("invalid pattern").trim().to_string()
    })
}

/// All non-empty matches as (start, end) byte offsets; chunks are cut at line boundaries and searched in parallel.
/// Second value: true when the list was capped.
/// `cancel` aborts early; the global match cap is shared by all chunks (bounded memory).
pub fn find_all(re: &Regex, b: &[u8], cancel: &AtomicBool) -> (Vec<(u64, u64)>, bool) {
    let mut cuts = vec![0usize];
    let mut s = 0;
    while s < b.len() {
        let e = (s + CHUNK).min(b.len());
        let e = if e >= b.len() { b.len() } else { memchr::memchr(b'\n', &b[e..]).map(|i| e + i + 1).unwrap_or(b.len()) };
        cuts.push(e);
        s = e;
    }
    let ranges: Vec<(usize, usize)> = cuts.windows(2).map(|w| (w[0], w[1])).collect();
    let total = AtomicUsize::new(0);
    let parts: Vec<Vec<(u64, u64)>> = ranges.par_iter().map(|&(s, e)| {
        let mut v = Vec::new();
        if cancel.load(Ordering::Relaxed) { return v; }
        for m in re.find_iter(&b[s..e]) {
            if m.end() == m.start() { continue; }
            if total.fetch_add(1, Ordering::Relaxed) >= MAX_MATCHES || cancel.load(Ordering::Relaxed) { break; }
            v.push(((s + m.start()) as u64, (s + m.end()) as u64));
        }
        v
    }).collect();
    let mut out = Vec::new();
    let mut capped = false;
    for p in parts {
        if out.len() + p.len() >= MAX_MATCHES { out.extend(p.into_iter().take(MAX_MATCHES - out.len())); capped = true; break; }
        out.extend(p);
    }
    (out, capped)
}

/// Adapt the replacement's case to the matched text (all upper, all lower, Capitalised).
pub fn preserve_case(matched: &str, rep: String) -> String {
    let letters: Vec<char> = matched.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.is_empty() { return rep; }
    if letters.iter().all(|c| c.is_uppercase()) && letters.len() > 1 { return rep.to_uppercase(); }
    if letters.iter().all(|c| c.is_lowercase()) { return rep.to_lowercase(); }
    if letters[0].is_uppercase() && letters[1..].iter().all(|c| c.is_lowercase()) {
        let mut cs = rep.chars();
        return match cs.next() { Some(f) => f.to_uppercase().collect::<String>() + &cs.as_str().to_lowercase(), None => rep };
    }
    rep
}

/// Replacement text for one match (`$1` expansion in regex mode, optional case preservation).
pub fn replacement(re: &Regex, matched: &[u8], rep: &str, o: &Opts) -> String {
    let s = if o.regex {
        match re.captures(matched) {
            Some(c) => { let mut d = Vec::new(); c.expand(rep.as_bytes(), &mut d); String::from_utf8_lossy(&d).into_owned() }
            None => rep.to_string(),
        }
    } else { rep.to_string() };
    if o.preserve { preserve_case(&String::from_utf8_lossy(matched), s) } else { s }
}

/// Replace every match in `text`; returns (new text, count).
pub fn replace_all(re: &Regex, text: &str, rep: &str, o: &Opts) -> (String, usize) {
    let b = text.as_bytes();
    let mut out = String::with_capacity(b.len());
    let (mut last, mut n) = (0, 0);
    for m in re.find_iter(b) {
        if m.end() == m.start() || !text.is_char_boundary(m.start()) || !text.is_char_boundary(m.end()) { continue; }
        out.push_str(&text[last..m.start()]);
        out.push_str(&replacement(re, &b[m.start()..m.end()], rep, o));
        last = m.end();
        n += 1;
    }
    out.push_str(&text[last..]);
    (out, n)
}

/// Result of `apply_replace`: the new bytes and how many hits were replaced or skipped (changed since the search).
pub struct Applied { pub bytes: Vec<u8>, pub applied: usize, pub skipped: usize }

/// Replace the given hits (`(byte start, matched length in chars)`, as found by an earlier search) in `bytes`.
/// Every hit is re-checked first: the regex must still match, non-empty, starting exactly at that offset and with the
/// same char length; otherwise the hit is skipped (the file changed). Offsets refer to the original `bytes`, so
/// earlier replacements never shift later ones. Hits overlapping an earlier one are skipped. Bytes outside the matches
/// (BOM, line endings, encoding) are copied untouched; a replacement containing a newline gets the file's line ending.
/// UTF-16 files (BOM FF FE / FE FF) are never touched: every hit counts as skipped.
pub fn apply_replace(bytes: &[u8], hits: &[(u64, usize)], re: &Regex, rep: &str, o: &Opts) -> Applied {
    let mut hs: Vec<(u64, usize)> = hits.to_vec();
    hs.sort();
    hs.dedup_by_key(|h| h.0);
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return Applied { bytes: bytes.to_vec(), applied: 0, skipped: hs.len() };
    }
    let crlf = {
        let n_crlf = memchr::memmem::find_iter(bytes, b"\r\n").count();
        n_crlf > 0 && n_crlf > memchr::memchr_iter(b'\n', bytes).count() - n_crlf
    };
    let mut out = Vec::with_capacity(bytes.len());
    let (mut last, mut applied, mut skipped) = (0usize, 0usize, 0usize);
    for (s, n) in hs {
        let s = s as usize;
        let m = if s >= last && s < bytes.len() { find_here(re, bytes, s, n) } else { None };
        let Some(end) = m else { skipped += 1; continue };
        let mut r = replacement(re, &bytes[s..end], rep, o);
        if r.contains('\n') {
            r = r.replace("\r\n", "\n");
            if crlf { r = r.replace('\n', "\r\n"); }
        }
        out.extend_from_slice(&bytes[last..s]);
        out.extend_from_slice(r.as_bytes());
        last = end;
        applied += 1;
    }
    out.extend_from_slice(&bytes[last..]);
    Applied { bytes: out, applied, skipped }
}

/// End offset of the match of `re` that starts exactly at byte `s`, is non-empty and `n` chars long, if any. The scan is
/// bounded to a window of `4 * n + 8` bytes after `s` (a match of n chars cannot be longer; the extra bytes keep `` / `$`
/// context right) so a stale hit costs O(window), not O(file). The left context stays the whole prefix.
fn find_here(re: &Regex, bytes: &[u8], s: usize, n: usize) -> Option<usize> {
    let hi = s.saturating_add(n.saturating_mul(4)).saturating_add(8).min(bytes.len());
    let m = re.find_at(&bytes[..hi], s)?;
    (m.start() == s && m.end() > s && String::from_utf8_lossy(&bytes[s..m.end()]).chars().count() == n).then_some(m.end())
}

/// Byte offsets in `text` for (line, char column) pairs (0-based); None when the position does not exist on that line.
pub fn line_col_to_byte(text: &str, pos: &[(usize, usize)]) -> Vec<Option<usize>> {
    let mut starts = vec![0usize];
    starts.extend(memchr::memchr_iter(b'\n', text.as_bytes()).map(|i| i + 1));
    pos.iter().map(|&(l, c)| {
        let s = *starts.get(l)?;
        let (i, ch) = text[s..].char_indices().nth(c)?;
        (ch != '\n').then_some(s + i)
    }).collect()
}

#[derive(Clone)]
pub struct Hit { pub path: PathBuf, pub rel: String, pub line: usize, pub start: u64, pub text: String, pub col: usize, pub mlen: usize,
    /// Char offset of the match inside `text` (the shown text is trimmed, so this differs from `col`).
    pub tcol: usize }

/// Byte range of the match inside a hit's shown text, None when it lies outside (very long line) or is empty.
pub fn hit_range(text: &str, tcol: usize, mlen: usize) -> Option<std::ops::Range<usize>> {
    let (s, _) = text.char_indices().nth(tcol)?;
    let e = text.char_indices().nth(tcol + mlen).map(|x| x.0).unwrap_or(text.len());
    (e > s).then_some(s..e)
}

/// One file's run of hits inside `FolderResult::hits` (hits of a file are contiguous).
#[derive(Clone, Debug, PartialEq)]
pub struct Group { pub rel: String, pub path: PathBuf, pub start: usize, pub len: usize }

/// A row of the grouped result list: a file header (index into the groups) or a hit (index into the hits).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FRow { File(usize), Hit(usize) }

pub fn group_hits(hits: &[Hit]) -> Vec<Group> {
    let mut g: Vec<Group> = vec![];
    for (i, h) in hits.iter().enumerate() {
        match g.last_mut() {
            Some(l) if l.rel == h.rel => l.len += 1,
            _ => g.push(Group { rel: h.rel.clone(), path: h.path.clone(), start: i, len: 1 }),
        }
    }
    g
}

/// Flattens groups into list rows: header, then its hits unless the file is collapsed.
pub fn flatten_rows(groups: &[Group], collapsed: &std::collections::HashSet<String>) -> Vec<FRow> {
    let mut r = Vec::with_capacity(groups.iter().map(|g| 1 + g.len).sum());
    for (gi, g) in groups.iter().enumerate() {
        r.push(FRow::File(gi));
        if !collapsed.contains(&g.rel) { r.extend((g.start..g.start + g.len).map(FRow::Hit)); }
    }
    r
}

/// Hits of `re` in `b` (one file's bytes), capped at 500 per file and MAX_HITS in total (`total` is shared by all files).
pub fn file_hits(b: &[u8], re: &Regex, p: &Path, rel: &str, cancel: &AtomicBool, total: &AtomicUsize) -> Vec<Hit> {
    let mut hits = vec![];
    let (mut line, mut cur) = (0usize, 0usize);
    // Current line bounds cached so many hits on one very long line stay linear.
    let (mut ls, mut le) = (usize::MAX, 0usize);
    let (mut col_pos, mut col_n) = (0usize, 0usize);
    for m in re.find_iter(b) {
        if m.end() == m.start() { continue; }
        if cancel.load(Ordering::Relaxed) { break; }
        if m.start() > le || ls == usize::MAX {
            line += memchr::memchr_iter(b'\n', &b[cur..m.start()]).count();
            cur = m.start();
            ls = memchr::memrchr(b'\n', &b[..m.start()]).map(|i| i + 1).unwrap_or(0);
            le = memchr::memchr(b'\n', &b[m.start()..]).map(|i| m.start() + i).unwrap_or(b.len());
            col_pos = ls; col_n = 0;
        }
        let mut seg = &b[ls..le];
        if seg.last() == Some(&b'\r') { seg = &seg[..seg.len() - 1]; }
        let lead = seg.iter().take_while(|c| **c == b' ' || **c == b'\t').count();
        let mut from = lead.min(m.start() - ls);
        // A match far into a long line: start the shown text just before it so it stays visible.
        if m.start() - ls > from + 160 {
            from = m.start() - ls - 40;
            while from < seg.len() && (seg[from] & 0xC0) == 0x80 { from += 1; }
        }
        let shown = &seg[from..seg.len().min(from + 200)];
        let tcol = seg[from..(m.start() - ls).max(from).min(seg.len())].iter().filter(|&&x| (x & 0xC0) != 0x80).count();
        col_n += b[col_pos..m.start()].iter().filter(|&&x| (x & 0xC0) != 0x80).count();
        col_pos = m.start();
        let col = col_n;
        hits.push(Hit { path: p.to_path_buf(), rel: rel.to_string(), line, start: m.start() as u64, text: String::from_utf8_lossy(shown).into_owned(), col, mlen: String::from_utf8_lossy(&b[m.start()..m.end()]).chars().count(), tcol });
        if hits.len() >= 500 || total.fetch_add(1, Ordering::Relaxed) >= MAX_HITS { break; }
    }
    hits
}

/// Hits in an in-memory text (an open tab's buffer): same shape as the disk hits, offsets relative to `text`.
pub fn text_hits(text: &str, re: &Regex, p: &Path, rel: &str) -> Vec<Hit> {
    file_hits(text.as_bytes(), re, p, rel, &AtomicBool::new(false), &AtomicUsize::new(0))
}

/// True when the file bytes (after an optional UTF-8 BOM) are valid UTF-8.
pub fn is_utf8_text(b: &[u8]) -> bool {
    std::str::from_utf8(b.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(b)).is_ok()
}

/// Where a file's hits came from: an open tab's buffer (line/col valid for that tab version) or the disk copy
/// (`map_tab`: id of the read-only mapped tab that was open on the file at the time, if any).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Src { Tab { id: u64, version: u64 }, Disk { map_tab: Option<u64> } }

/// What the file looks like now when a replace starts.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TabNow { None, Map(u64), Edit(u64, u64), Other }

/// May hits of source `s` still be applied given the current tab state? A tab-sourced hit needs the same tab at the
/// same version; a disk hit needs the same (or no) mapped tab, never a tab opened or edited since the search.
pub fn src_ok(s: Src, now: TabNow) -> bool {
    match (s, now) {
        (Src::Tab { id, version }, TabNow::Edit(i, v)) => id == i && version == v,
        (Src::Disk { map_tab: None }, TabNow::None) => true,
        (Src::Disk { map_tab: Some(a) }, TabNow::Map(b)) => a == b,
        _ => false,
    }
}

/// Snapshot of an open tab taken on the UI thread (a rope clone is cheap) so the scan can run in the background.
pub enum Snap { Map, Edit(u64, ropey::Rope) }
pub struct TabSnap { pub path: PathBuf, pub id: u64, pub snap: Snap }

/// Replace, for files open in an editable tab, the disk hits by hits from the tab snapshot; returns the hits and the
/// source of every file's hits.
pub fn overlay(hits: Vec<Hit>, snaps: &[TabSnap], re: &Regex) -> (Vec<Hit>, std::collections::HashMap<PathBuf, Src>) {
    let mut out = Vec::with_capacity(hits.len());
    let mut srcs = std::collections::HashMap::new();
    let mut i = 0;
    while i < hits.len() {
        let mut j = i;
        while j < hits.len() && hits[j].rel == hits[i].rel { j += 1; }
        let path = hits[i].path.clone();
        match snaps.iter().find(|t| t.path == path) {
            Some(TabSnap { id, snap: Snap::Edit(v, rope), .. }) => {
                srcs.insert(path.clone(), Src::Tab { id: *id, version: *v });
                out.extend(text_hits(&rope.to_string(), re, &path, &hits[i].rel));
            }
            other => {
                srcs.insert(path, Src::Disk { map_tab: other.map(|t| t.id) });
                out.extend(hits[i..j].iter().cloned());
            }
        }
        i = j;
    }
    (out, srcs)
}

pub struct FolderResult { pub hits: Vec<Hit>, pub files: usize, pub capped: bool,
    /// Files skipped because their text is not UTF-8 (hit offsets and replacements would be wrong for them).
    pub skipped: usize }

/// Folder search skips files larger than this.
const MAX_FILE: u64 = 256 * 1024 * 1024;
pub const DEFAULT_EXCLUDE: &str = ".git, node_modules, target, dist, build, *.min.js, *.map";

/// Folder-search file filters: comma-separated globs (VS Code-like), plus ignore-file handling.
#[derive(Clone, Debug, PartialEq)]
pub struct Filters { pub include: String, pub exclude: String, pub use_ignore: bool }

impl Default for Filters {
    fn default() -> Self { Self { include: String::new(), exclude: DEFAULT_EXCLUDE.to_string(), use_ignore: true } }
}

fn globs(s: &str) -> impl Iterator<Item = &str> { s.split(',').map(str::trim).filter(|p| !p.is_empty()) }

impl Filters {
    pub fn default_excludes() -> Self { Self::default() }

    /// First invalid glob (include or exclude) as a UI message, None when all are fine.
    pub fn validate(&self) -> Option<String> {
        for (kind, list) in [("include", &self.include), ("exclude", &self.exclude)] {
            for g in globs(list) {
                let mut b = ignore::overrides::OverrideBuilder::new(".");
                if let Err(e) = b.add(g) { return Some(format!("{kind} '{g}': {e}")); }
            }
        }
        None
    }

    /// Include globs whitelist (a plain folder name also covers its content); exclude globs are
    /// negated and added last so they win. Invalid patterns are skipped.
    fn overrides(&self, root: &Path) -> Option<ignore::overrides::Override> {
        let mut b = ignore::overrides::OverrideBuilder::new(root);
        for g in globs(&self.include) {
            let g = g.trim_start_matches('!');
            let _ = b.add(g);
            if !g.ends_with("/**") && !g.ends_with('*') { let _ = b.add(&format!("{}/**", g.trim_end_matches('/'))); }
        }
        for g in globs(&self.exclude) {
            let g = g.trim_start_matches('!');
            let _ = b.add(&format!("!{g}"));
            if !g.ends_with("/**") { let _ = b.add(&format!("!{}/**", g.trim_end_matches('/'))); }
        }
        b.build().ok()
    }
}

/// Folder walk with default excludes (gitignore aware).
pub fn search_folder(root: &Path, re: &Regex, cancel: &AtomicBool) -> FolderResult {
    search_folder_f(root, re, &Filters::default(), cancel)
}

/// Walk `root` applying `f`, then parallel per-file search; binary files skipped.
pub fn search_folder_f(root: &Path, re: &Regex, f: &Filters, cancel: &AtomicBool) -> FolderResult {
    let mut wb = ignore::WalkBuilder::new(root);
    wb.hidden(false).follow_links(false);
    if !f.use_ignore { wb.standard_filters(false); }
    if let Some(o) = f.overrides(root) { wb.overrides(o); }
    let walker = wb.build();
    let files: Vec<PathBuf> = walker.flatten().filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false)).map(|e| e.into_path()).collect();
    let total = AtomicUsize::new(0);
    let nfiles = AtomicUsize::new(0);
    let nskip = AtomicUsize::new(0);
    let per: Vec<Vec<Hit>> = files.par_iter().map(|p| {
        if cancel.load(Ordering::Relaxed) || total.load(Ordering::Relaxed) >= MAX_HITS { return vec![]; }
        let Ok(f) = File::open(p) else { return vec![] };
        let Ok(md) = f.metadata() else { return vec![] };
        if md.len() == 0 || md.len() > MAX_FILE { return vec![]; }
        // Small files are read (no lingering mapping that could block other programs); big ones are mapped briefly.
        let mut mem = Vec::new();
        let map;
        let b: &[u8] = if md.len() < crate::doc::MAP_MIN {
            if std::io::Read::read_to_end(&mut &f, &mut mem).is_err() { return vec![]; }
            &mem
        } else {
            let Ok(m) = (unsafe { memmap2::Mmap::map(&f) }) else { return vec![] };
            map = m; &map
        };
        if memchr::memchr(0, &b[..b.len().min(8192)]).is_some() { return vec![]; }
        if !is_utf8_text(b) { nskip.fetch_add(1, Ordering::Relaxed); return vec![]; }
        let rel = p.strip_prefix(root).unwrap_or(p).to_string_lossy().into_owned();
        let hits = file_hits(b, re, p, &rel, cancel, &total);
        if !hits.is_empty() { nfiles.fetch_add(1, Ordering::Relaxed); }
        hits
    }).collect();
    let mut hits: Vec<Hit> = per.into_iter().flatten().collect();
    let capped = hits.len() >= MAX_HITS;
    hits.truncate(MAX_HITS);
    FolderResult { hits, files: nfiles.load(Ordering::Relaxed), capped, skipped: nskip.load(Ordering::Relaxed) }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn hit(rel: &str, line: usize) -> Hit { Hit { path: PathBuf::from(rel), rel: rel.into(), line, start: 0, text: String::new(), col: 0, mlen: 1, tcol: 0 } }

    fn ap(text: &[u8], q: &str, o: Opts, rep: &str) -> (String, usize, usize) {
        let re = build(q, &o).unwrap();
        let hits: Vec<(u64, usize)> = re.find_iter(text).filter(|m| m.end() > m.start()).map(|m| (m.start() as u64, String::from_utf8_lossy(&text[m.start()..m.end()]).chars().count())).collect();
        let r = apply_replace(text, &hits, &re, rep, &o);
        (String::from_utf8_lossy(&r.bytes).into_owned(), r.applied, r.skipped)
    }

    #[test]
    fn apply_multi_hit_same_line_and_shifting() {
        // replacement longer and shorter than the match; later offsets must not drift
        assert_eq!(ap(b"foo foo\nx foo foo foo\n", "foo", Opts { case: true, ..Default::default() }, "quux!"), ("quux! quux!\nx quux! quux! quux!\n".into(), 5, 0));
        assert_eq!(ap(b"aaa bbb aaa", "aaa", Opts { case: true, ..Default::default() }, "z"), ("z bbb z".into(), 2, 0));
        assert_eq!(ap(b"abab", "ab", Opts::default(), ""), (String::new(), 2, 0));
    }

    #[test]
    fn apply_skips_changed_hits() {
        let o = Opts { case: true, ..Default::default() };
        let re = build("foo", &o).unwrap();
        let old = b"foo bar foo baz foo";
        let hits: Vec<(u64, usize)> = re.find_iter(old).map(|m| (m.start() as u64, 3)).collect();
        // file changed: the first foo became fox and the third is gone
        let new = b"fox bar foo baz xyz";
        let r = apply_replace(new, &hits, &re, "X", &o);
        assert_eq!(String::from_utf8_lossy(&r.bytes), "fox bar X baz xyz");
        assert_eq!((r.applied, r.skipped), (1, 2));
        // out-of-range offset and overlapping duplicates are skipped, not panics
        let r = apply_replace(b"foo", &[(0, 3), (0, 3), (50, 3), (2, 3)], &re, "X", &o);
        assert_eq!((String::from_utf8_lossy(&r.bytes).into_owned(), r.applied, r.skipped), ("X".into(), 1, 2));
        // wrong length recorded -> treated as changed
        let r = apply_replace(b"foo", &[(0, 2)], &re, "X", &o);
        assert_eq!((r.applied, r.skipped, r.bytes), (0, 1, b"foo".to_vec()));
    }

    #[test]
    fn apply_regex_groups_and_preserve_case() {
        let o = Opts { regex: true, case: true, ..Default::default() };
        assert_eq!(ap(b"a=1; b=22", r"(\w)=(\d+)", o, "$2:$1"), ("1:a; 22:b".into(), 2, 0));
        let p = Opts { preserve: true, ..Default::default() };
        assert_eq!(ap(b"Foo FOO foo", "foo", p, "bar"), ("Bar BAR bar".into(), 3, 0));
        // word mode: boundaries checked at the offset (context before the offset counts)
        let w = Opts { word: true, case: true, ..Default::default() };
        let re = build("cat", &w).unwrap();
        let r = apply_replace(b"concat cat", &[(3, 3), (7, 3)], &re, "dog", &w);
        assert_eq!((String::from_utf8_lossy(&r.bytes).into_owned(), r.applied, r.skipped), ("concat dog".into(), 1, 1));
    }

    #[test]
    fn apply_keeps_crlf_bom_and_skips_utf16() {
        let o = Opts { case: true, ..Default::default() };
        assert_eq!(ap(b"\xEF\xBB\xBFa foo\r\nfoo b\r\n", "foo", o, "X").0.as_bytes(), b"\xEF\xBB\xBFa X\r\nX b\r\n");
        // a replacement with a newline takes the file's line ending
        let (t, ..) = ap(b"a\r\nfoo\r\nb\r\n", "foo", o, "x\ny");
        assert_eq!(t, "a\r\nx\r\ny\r\nb\r\n");
        let (t, ..) = ap(b"a\nfoo\n", "foo", o, "x\ny");
        assert_eq!(t, "a\nx\ny\n");
        // regex that spans the CRLF
        let ro = Opts { regex: true, case: true, ..Default::default() };
        assert_eq!(ap(b"a\r\nb\r\n", r"a\r\n", ro, "").0, "b\r\n");
        let u16b: Vec<u8> = [0xFF, 0xFE].into_iter().chain("foo".encode_utf16().flat_map(|u| u.to_le_bytes())).collect();
        let re = build("foo", &o).unwrap();
        let r = apply_replace(&u16b, &[(2, 3)], &re, "X", &o);
        assert_eq!((r.applied, r.skipped, r.bytes), (0, 1, u16b));
    }

    #[test]
    fn line_col_maps_to_bytes() {
        let t = "ab\n\u{e9}\u{e9}x\n\nlast";
        assert_eq!(line_col_to_byte(t, &[(0, 0), (0, 1), (1, 2), (3, 0), (3, 3), (2, 0), (9, 0)]), vec![Some(0), Some(1), Some(7), Some(10), Some(13), None, None]);
    }

    #[test]
    fn text_hits_match_disk_hits() {
        let re = build("foo", &Opts::default()).unwrap();
        let h = text_hits("a\n  x foo foo\n", &re, Path::new("p"), "p");
        assert_eq!(h.iter().map(|x| (x.line, x.col, x.start)).collect::<Vec<_>>(), vec![(1, 4, 6), (1, 8, 10)]);
    }

    #[test]
    fn stale_hit_is_verified_anchored() {
        let o = Opts { case: true, ..Default::default() };
        let re = build("foo", &o).unwrap();
        // the hit at 0 no longer matches; a later "foo" must not be taken instead
        let mut text = b"xyz bar ".to_vec();
        text.extend(vec![b'.'; 1 << 20]);
        text.extend_from_slice(b" foo");
        let r = apply_replace(&text, &[(0, 3)], &re, "Q", &o);
        assert_eq!((r.applied, r.skipped), (0, 1));
        assert_eq!(r.bytes, text);
        // word boundary context at the window edge still holds: "foo" followed by a word char is not a \b match
        let ow = Opts { case: true, word: true, ..Default::default() };
        let rw = build("foo", &ow).unwrap();
        let r = apply_replace(b"foox foo", &[(0, 3), (5, 3)], &rw, "Q", &ow);
        assert_eq!((r.applied, r.skipped), (1, 1));
        assert_eq!(r.bytes, b"foox Q");
    }

    #[test]
    fn non_utf8_files_are_skipped() {
        assert!(is_utf8_text("caf\u{e9} foo".as_bytes()));
        assert!(is_utf8_text(b"\xEF\xBB\xBFfoo"));
        assert!(!is_utf8_text(b"caf\xE9 foo"));
        assert!(!is_utf8_text(b"\xEF\xBB\xBFcaf\xE9 foo"));
        let d = std::env::temp_dir().join(format!("nib-sf-nonutf8-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("lat.txt"), b"caf\xE9 needle\n").unwrap();
        std::fs::write(d.join("ok.txt"), "caf\u{e9} needle\n").unwrap();
        let re = build("needle", &Opts::default()).unwrap();
        let r = search_folder_f(&d, &re, &Filters { include: String::new(), exclude: String::new(), use_ignore: false }, &AtomicBool::new(false));
        assert!(r.hits.len() == 1 && r.hits[0].rel == "ok.txt", "hits {:?}", r.hits.iter().map(|h| &h.rel).collect::<Vec<_>>());
        assert_eq!(r.skipped, 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn src_ok_rules() {
        let t = Src::Tab { id: 1, version: 5 };
        assert!(src_ok(t, TabNow::Edit(1, 5)));
        assert!(!src_ok(t, TabNow::Edit(1, 6)), "tab edited since the search");
        assert!(!src_ok(t, TabNow::Edit(2, 5)));
        assert!(!src_ok(t, TabNow::None), "tab closed: tab offsets never go to disk");
        assert!(!src_ok(t, TabNow::Map(1)));
        let d = Src::Disk { map_tab: None };
        assert!(src_ok(d, TabNow::None));
        assert!(!src_ok(d, TabNow::Edit(3, 0)), "tab opened after the search");
        assert!(!src_ok(d, TabNow::Map(3)));
        assert!(src_ok(Src::Disk { map_tab: Some(3) }, TabNow::Map(3)));
        assert!(!src_ok(Src::Disk { map_tab: Some(3) }, TabNow::Edit(3, 0)));
        assert!(!src_ok(d, TabNow::Other));
    }

    #[test]
    fn overlay_tags_sources() {
        let re = build("foo", &Opts::default()).unwrap();
        let disk = vec![hit("a.rs", 0), hit("b.rs", 1)];
        let snaps = vec![TabSnap { path: "a.rs".into(), id: 7, snap: Snap::Edit(3, ropey::Rope::from_str("x\nfoo foo\n")) }, TabSnap { path: "b.rs".into(), id: 8, snap: Snap::Map }];
        let (h, srcs) = overlay(disk, &snaps, &re);
        assert_eq!(h.iter().filter(|x| x.rel == "a.rs").count(), 2);
        assert_eq!(h.iter().filter(|x| x.rel == "b.rs").count(), 1);
        assert_eq!(srcs[Path::new("a.rs")], Src::Tab { id: 7, version: 3 });
        assert_eq!(srcs[Path::new("b.rs")], Src::Disk { map_tab: Some(8) });
    }

    #[test]
    fn group_and_flatten_rows() {
        let hits = vec![hit("a.rs", 1), hit("a.rs", 4), hit("b/c.rs", 0), hit("d.rs", 2), hit("d.rs", 3), hit("d.rs", 9)];
        let g = group_hits(&hits);
        assert_eq!(g.iter().map(|x| (x.rel.as_str(), x.start, x.len)).collect::<Vec<_>>(), vec![("a.rs", 0, 2), ("b/c.rs", 2, 1), ("d.rs", 3, 3)]);
        let none = std::collections::HashSet::new();
        assert_eq!(flatten_rows(&g, &none), vec![FRow::File(0), FRow::Hit(0), FRow::Hit(1), FRow::File(1), FRow::Hit(2), FRow::File(2), FRow::Hit(3), FRow::Hit(4), FRow::Hit(5)]);
        let col: std::collections::HashSet<String> = ["a.rs".to_string(), "d.rs".to_string()].into();
        assert_eq!(flatten_rows(&g, &col), vec![FRow::File(0), FRow::File(1), FRow::Hit(2), FRow::File(2)]);
        assert!(group_hits(&[]).is_empty() && flatten_rows(&[], &none).is_empty());
    }

    #[test]
    fn hit_range_is_char_based() {
        assert_eq!(hit_range("let x = foo;", 8, 3), Some(8..11));
        let t = "\u{e9}\u{e9} foo";
        assert_eq!(hit_range(t, 3, 3), Some(5..8));
        assert_eq!(&t[5..8], "foo");
        assert_eq!(hit_range("abc", 5, 2), None);
        assert_eq!(hit_range("abc", 1, 99), Some(1..3));
        assert_eq!(hit_range("abc", 1, 0), None);
    }

    #[test]
    fn folder_hit_text_offsets() {
        let d = tree("hitoff");
        std::fs::write(d.join("a.txt"), format!("    \u{e9}x foo bar\n{}foo\n", "y".repeat(400))).unwrap();
        let re = build("foo", &Opts::default()).unwrap();
        let r = search_folder_f(&d, &re, &Filters { include: "a.txt".into(), exclude: String::new(), use_ignore: false }, &AtomicBool::new(false));
        assert_eq!(r.hits.len(), 2);
        for h in &r.hits {
            let rg = hit_range(&h.text, h.tcol, h.mlen).expect("range");
            assert_eq!(&h.text[rg], "foo");
        }
        assert_eq!((r.hits[0].col, r.hits[0].tcol), (7, 3));
    }

    #[test]
    fn replace_all_byte_regex_mid_char_does_not_panic() {
        // (?-u:\xA9) matches the second byte of 'é', which is not a char boundary.
        let o = Opts { regex: true, case: true, ..Default::default() };
        let re = build(r"(?-u:\xA9)", &o).unwrap();
        let (out, n) = replace_all(&re, "caf\u{e9} \u{e9}", "X", &o);
        assert_eq!(n, 0);
        assert_eq!(out, "caf\u{e9} \u{e9}");
        let re = build("a", &o).unwrap();
        assert_eq!(replace_all(&re, "banana", "o", &o), ("bonono".to_string(), 3));
    }

    fn tree(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nib-sf-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for (p, c) in [
            ("a.ts", "needle"), ("sub/deep/b.ts", "needle"), ("sub/c.rs", "needle"), ("src/d.rs", "needle"),
            ("node_modules/e.ts", "needle"), ("x.min.js", "needle"), ("bin.dat", "needle\0\0"), ("ign/f.txt", "needle"), (".gitignore", "ign/\n"),
        ] {
            let f = d.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, c).unwrap();
        }
        d
    }
    fn run(d: &Path, inc: &str, exc: &str, ig: bool) -> Vec<String> {
        let re = build("needle", &Opts::default()).unwrap();
        let f = Filters { include: inc.into(), exclude: exc.into(), use_ignore: ig };
        let mut v: Vec<String> = search_folder_f(d, &re, &f, &AtomicBool::new(false)).hits.into_iter().map(|h| h.rel.replace('\\', "/")).collect();
        v.sort(); v
    }

    #[test]
    fn include_exclude_prune_and_defaults() {
        let d = tree("f");
        // defaults: node_modules, *.min.js and binary skipped; .gitignore not honoured without a git repo, so ign/ appears
        let all = run(&d, "", DEFAULT_EXCLUDE, false);
        assert_eq!(all, ["a.ts", "ign/f.txt", "src/d.rs", "sub/c.rs", "sub/deep/b.ts"]);
        // include *.ts matches at any depth
        assert_eq!(run(&d, "*.ts", DEFAULT_EXCLUDE, false), ["a.ts", "sub/deep/b.ts"]);
        // folder include
        assert_eq!(run(&d, "src/**", "", false), ["src/d.rs"]);
        assert_eq!(run(&d, "src", "", false), ["src/d.rs"]);
        // exclude wins over include, prunes directory
        assert_eq!(run(&d, "*.ts, *.rs", "sub", false), ["a.ts", "node_modules/e.ts", "src/d.rs"]);
        // empty exclude shows node_modules and min.js
        let none = run(&d, "", "", false);
        assert!(none.contains(&"node_modules/e.ts".to_string()) && none.contains(&"x.min.js".to_string()));
        // wrapper keeps working
        let re = build("needle", &Opts::default()).unwrap();
        assert_eq!(search_folder(&d, &re, &AtomicBool::new(false)).hits.len(), 5);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn use_ignore_honours_gitignore() {
        let d = tree("g");
        std::fs::create_dir_all(d.join(".git")).unwrap();
        let on = run(&d, "", DEFAULT_EXCLUDE, true);
        assert!(!on.contains(&"ign/f.txt".to_string()));
        let off = run(&d, "", DEFAULT_EXCLUDE, false);
        assert!(off.contains(&"ign/f.txt".to_string()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn bad_glob_is_ignored_and_reported() {
        let f = Filters { include: "[abc".into(), exclude: "ok, {".into(), use_ignore: true };
        assert!(f.validate().unwrap().contains("include"));
        assert!(Filters::default().validate().is_none());
        let d = tree("h");
        assert_eq!(run(&d, "[abc", "{", false).len(), 7);
        let _ = std::fs::remove_dir_all(&d);
    }
}
