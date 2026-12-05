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

pub struct Hit { pub path: PathBuf, pub rel: String, pub line: usize, pub start: u64, pub text: String, pub col: usize, pub mlen: usize }

pub struct FolderResult { pub hits: Vec<Hit>, pub files: usize, pub capped: bool }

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
        let rel = p.strip_prefix(root).unwrap_or(p).to_string_lossy().into_owned();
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
            let from = lead.min(m.start() - ls);
            let shown = &seg[from..seg.len().min(from + 200)];
            col_n += b[col_pos..m.start()].iter().filter(|&&x| (x & 0xC0) != 0x80).count();
            col_pos = m.start();
            let col = col_n;
            hits.push(Hit { path: p.clone(), rel: rel.clone(), line, start: m.start() as u64, text: String::from_utf8_lossy(shown).into_owned(), col, mlen: String::from_utf8_lossy(&b[m.start()..m.end()]).chars().count() });
            if hits.len() >= 500 || total.fetch_add(1, Ordering::Relaxed) >= MAX_HITS { break; }
        }
        if !hits.is_empty() { nfiles.fetch_add(1, Ordering::Relaxed); }
        hits
    }).collect();
    let mut hits: Vec<Hit> = per.into_iter().flatten().collect();
    let capped = hits.len() >= MAX_HITS;
    hits.truncate(MAX_HITS);
    FolderResult { hits, files: nfiles.load(Ordering::Relaxed), capped }
}

#[cfg(test)]
mod tests {
    use super::*;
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
