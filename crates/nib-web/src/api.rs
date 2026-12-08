//! API endpoints (all read-only). Every path parameter goes through `sec::resolve`/`open_file`
//! (or the git-path rules) and every output is size capped.
use crate::gitx::{self, DIFF_CAP};
use crate::http::{pct_encode, Body, Request, Response};
use crate::sec::{self, ApiErr, Root};
use crate::server::{Recent, Slot, State};
use crate::sys;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::SystemTime;
use std::time::{Duration, Instant};

type R = Result<Response, ApiErr>;

pub const PAGE_MAX_LINES: usize = 2000;
pub const PAGE_MAX_BYTES: usize = 256 * 1024;
pub const LINE_MAX_CHARS: usize = 4000;
const LINE_KEEP_BYTES: usize = 16 * 1024;
pub const TREE_MAX: usize = 5000;
pub const SEARCH_MAX_HITS: usize = 500;
pub const SEARCH_TIME: Duration = Duration::from_secs(5);
const TEXT_MAX_SIZE: u64 = 256 * 1024 * 1024;
const UTF16_MAX_SIZE: u64 = 8 * 1024 * 1024;
const RAW_MAX: u64 = 50 * 1024 * 1024;
const RENDER_MAX: usize = 1024 * 1024;
const COMPARE_MAX: u64 = 20 * 1024 * 1024;
/// Files above this size are scanned/decoded under a heavy_jobs slot (small pages stay slot-free so the
/// UI never gets a spurious 503 for ordinary files).
const HEAVY_FILE_BYTES: u64 = 1024 * 1024;
/// Response CSP for SVG served as an image: no script, no network, nothing but inline style and data images.
pub const SVG_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; img-src data:; sandbox";

pub(crate) fn ok(v: Value) -> R {
    Ok(Response::json(200, &v))
}

pub(crate) fn busy() -> ApiErr {
    ApiErr::new(503, "server busy, try again")
}

// ---------------------------------------------------------------- params

pub(crate) fn root_by_id<'a>(st: &'a State, id: Option<&str>) -> Result<(usize, &'a Root), ApiErr> {
    let id = id.ok_or_else(|| ApiErr::new(400, "missing root"))?;
    st.roots.iter().enumerate().find(|(_, r)| r.id == id).ok_or_else(|| ApiErr::new(404, "unknown root"))
}

fn root_of<'a>(st: &'a State, req: &Request) -> Result<(usize, &'a Root), ApiErr> {
    root_by_id(st, req.q("root"))
}

fn num(req: &Request, key: &str, def: usize, min: usize, max: usize) -> usize {
    req.q(key).and_then(|v| v.parse::<usize>().ok()).unwrap_or(def).clamp(min, max)
}

fn flag(req: &Request, key: &str) -> bool {
    matches!(req.q(key), Some("1" | "true"))
}

fn mtime_secs(m: &std::fs::Metadata) -> Option<u64> {
    m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs())
}

fn cut_chars(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((i, _)) => s[..i].to_string(),
        None => s.to_string(),
    }
}

// ---------------------------------------------------------------- git helpers

fn has_git_ancestor(p: &Path) -> bool {
    p.ancestors().any(|a| a.join(".git").exists())
}

/// Run a git call under a job slot with the repository trust setting; maps failures to API errors.
pub(crate) fn git_slot(st: &State, root: &Root, f: impl FnOnce(Option<&Path>) -> Result<gitx::GitOut, String>) -> Result<gitx::GitOut, ApiErr> {
    let _slot = Slot::acquire(&st.git_jobs, 6).ok_or_else(busy)?;
    let trust = if st.trust_git { Some(root.path.as_path()) } else { None };
    f(trust).map_err(|e| if e.contains("timed out") { ApiErr::new(504, e) } else { ApiErr::new(500, "git is not available") })
}

pub(crate) fn git_run(st: &State, root: &Root, args: &[&str], cap: usize) -> Result<gitx::GitOut, ApiErr> {
    git_slot(st, root, |trust| gitx::run(&root.path, trust, args, Duration::from_secs(15), cap))
}

/// (toplevel, prefix of the root inside it, with trailing '/' unless empty); cached per root.
pub(crate) fn git_top(st: &State, idx: usize, root: &Root) -> Result<(PathBuf, String), ApiErr> {
    if let Some(v) = st.git_tops.lock().ok().and_then(|m| m.get(&idx).cloned()) {
        return Ok(v);
    }
    let o = git_run(st, root, &["rev-parse", "--show-toplevel"], 4096)?;
    if o.code != 0 {
        return Err(gitx::err_of(&o));
    }
    let top = String::from_utf8_lossy(&o.stdout).trim().to_string();
    let top = sec::canonical(Path::new(&top)).map_err(|_| ApiErr::new(400, "not a git repository"))?;
    let prefix = match root.path.strip_prefix(&top) {
        Ok(p) => {
            let s = sec::rel_string(p);
            if s.is_empty() {
                s
            } else {
                format!("{s}/")
            }
        }
        Err(_) => return Err(ApiErr::new(400, "not a git repository")),
    };
    if let Ok(mut m) = st.git_tops.lock() {
        m.insert(idx, (top.clone(), prefix.clone()));
    }
    Ok((top, prefix))
}

pub(crate) fn strip_prefix_path(prefix: &str, p: &str) -> Option<String> {
    if prefix.is_empty() {
        Some(p.to_string())
    } else {
        p.strip_prefix(prefix).map(|s| s.to_string())
    }
}

/// Validate a path that is passed to git as a pathspec (may no longer exist on disk).
fn git_path<'a>(st: &State, p: &'a str) -> Result<&'a str, ApiErr> {
    let comps = sec::rel_components(p)?;
    if comps.is_empty() {
        return Err(ApiErr::new(400, "missing path"));
    }
    if sec::blocked_rel(p, st.allow_secrets) {
        return Err(ApiErr::new(403, "path is blocked by the secrets policy"));
    }
    Ok(p.trim_end_matches('/'))
}

/// Resolve a client-supplied revision to the full hash of a *commit*. Blob/tree hashes (which `git show`
/// would happily print, bypassing the path blocklist) are rejected; only the resolved hash is used after.
fn resolve_commit(st: &State, root: &Root, h: &str) -> Result<String, ApiErr> {
    if !gitx::valid_hash(h) {
        return Err(ApiErr::new(400, "invalid commit hash"));
    }
    verify_commit(st, root, h, "unknown revision (not a commit)")
}

/// Full hash of the commit `r` names (`rev-parse --verify r^{commit}`); `r` must already be validated.
fn verify_commit(st: &State, root: &Root, r: &str, missing: &str) -> Result<String, ApiErr> {
    let spec = format!("{r}^{{commit}}");
    let o = git_run(st, root, &["rev-parse", "--verify", "--quiet", "--end-of-options", spec.as_str()], 4096)?;
    let full = String::from_utf8_lossy(&o.stdout).trim().to_string();
    if o.code != 0 || full.len() < 40 || !gitx::valid_hash(&full) {
        if o.code != 0 && o.stderr.to_ascii_lowercase().contains("dubious ownership") {
            return Err(gitx::err_of(&o));
        }
        return Err(ApiErr::new(404, missing));
    }
    Ok(full)
}

/// Characters allowed in a branch name here (anything else, `@{`, `^`, `~`, `:` ... could name reflog entries,
/// stashes or trees), and no `..`.
fn name_chars_ok(n: &str) -> bool {
    !n.is_empty() && n.len() <= 200 && !n.starts_with(['-', '/']) && !n.ends_with('/') && !n.contains("..") && n.chars().all(|c| c.is_alphanumeric() || "._-/+#=".contains(c))
}

/// A client-supplied revision that git may resolve as is: `HEAD`, a hex commit hash, or a full branch name
/// (`refs/heads/..`, `refs/remotes/..`). Reflog (`HEAD@{1}`, `stash@{0}`), `refs/notes`, `refs/original` and every
/// other namespace are refused, so read-only clients cannot reach unreachable commits or stashes.
/// Short branch names (`main`, `origin/dev`) are mapped to full names by `resolve_ref`.
pub(crate) fn ref_ok(r: &str) -> bool {
    if r.is_empty() || r.len() > 200 {
        return false;
    }
    if r == "HEAD" || gitx::valid_hash(r) {
        return true;
    }
    r.strip_prefix("refs/heads/").or_else(|| r.strip_prefix("refs/remotes/")).is_some_and(name_chars_ok)
}

/// Resolve a branch / tag / revision (or a commit hash) to the full hash of a *commit*; only that hash is used after.
fn resolve_ref(st: &State, root: &Root, r: &str) -> Result<String, ApiErr> {
    let full_name;
    let r = if ref_ok(r) {
        r
    } else {
        if !name_chars_ok(r) {
            return Err(ApiErr::new(400, "invalid ref"));
        }
        // a short branch name: only names that `for-each-ref refs/heads refs/remotes` lists
        let o = git_run(st, root, &["for-each-ref", "--format=%(refname)", "refs/heads", "refs/remotes"], 512 * 1024)?;
        if o.code != 0 {
            return Err(gitx::err_of(&o));
        }
        let text = String::from_utf8_lossy(&o.stdout);
        let (local, remote) = (format!("refs/heads/{r}"), format!("refs/remotes/{r}"));
        let found = text.lines().find(|l| *l == local).or_else(|| text.lines().find(|l| *l == remote));
        let Some(f) = found else {
            return Err(ApiErr::new(404, "unknown ref (not a commit)"));
        };
        full_name = f.to_string();
        full_name.as_str()
    };
    verify_commit(st, root, r, "unknown ref (not a commit)")
}

/// `-z --name-status` output -> (path, status letter); renames/copies yield the new path.
pub(crate) fn parse_name_status(t: &str) -> Vec<(String, String)> {
    let mut files = Vec::new();
    let mut it = t.split('\0').filter(|s| !s.is_empty());
    while let Some(s) = it.next() {
        let st_ch = s.chars().next().unwrap_or('M');
        if matches!(st_ch, 'R' | 'C') {
            let _old = it.next();
            if let Some(new) = it.next() {
                files.push((new.to_string(), st_ch.to_string()));
            }
        } else if let Some(p) = it.next() {
            files.push((p.to_string(), st_ch.to_string()));
        }
    }
    files
}

/// `-z --numstat` output -> path -> (additions, deletions); binary files have `None`.
pub(crate) fn parse_numstat(t: &str) -> HashMap<String, (Option<u64>, Option<u64>)> {
    let mut stats = HashMap::new();
    let mut it = t.split('\0').filter(|s| !s.is_empty());
    while let Some(rec) = it.next() {
        let mut p = rec.splitn(3, '\t');
        let (a, d, path) = (p.next().unwrap_or(""), p.next().unwrap_or(""), p.next().unwrap_or(""));
        let path = if path.is_empty() {
            let _old = it.next();
            it.next().unwrap_or("").to_string()
        } else {
            path.to_string()
        };
        stats.insert(path, (a.parse().ok(), d.parse().ok()));
    }
    stats
}

/// `for-each-ref --format=%(refname)%09%(objectname)` output -> (local, remote) as (short name, hash).
/// `refs/remotes/<r>/HEAD` aliases are dropped.
pub(crate) fn parse_branches(t: &str) -> (Vec<(String, String)>, Vec<(String, String)>) {
    let (mut local, mut remote) = (Vec::new(), Vec::new());
    for line in t.lines() {
        let Some((name, hash)) = line.split_once('\t') else { continue };
        let hash = hash.trim();
        if !gitx::valid_hash(hash) {
            continue;
        }
        if let Some(n) = name.strip_prefix("refs/heads/") {
            local.push((n.to_string(), hash.to_string()));
        } else if let Some(n) = name.strip_prefix("refs/remotes/") {
            if !n.ends_with("/HEAD") && n.contains('/') {
                remote.push((n.to_string(), hash.to_string()));
            }
        }
    }
    (local, remote)
}

// ---------------------------------------------------------------- info

pub fn info(st: &State, edit: Value) -> R {
    let on = st.edit.enabled;
    let roots: Vec<Value> = st.roots.iter().map(|r| json!({ "id": r.id, "name": r.name, "path_display": r.path.to_string_lossy() })).collect();
    let recent: Vec<Value> = st
        .recents
        .lock()
        .map(|g| g.iter().map(|r| json!({ "root": r.root, "path": r.path, "kind": r.kind, "at": r.at })).collect())
        .unwrap_or_default();
    ok(json!({
        "name": "Nib",
        "version": env!("CARGO_PKG_VERSION"),
        "roots": roots,
        "readonly": !on,
        "edit": edit,
        "features": { "edit": on, "terminal": false, "gitWrite": on, "sqlite": true, "markdown": true, "html": true, "images": true, "search": true, "compare": true },
        "recent": recent,
    }))
}

// ---------------------------------------------------------------- tree

#[derive(Default)]
struct StatusMap {
    /// status of exact paths (files, or whole untracked/ignored directories)
    exact: HashMap<String, char>,
    /// aggregated status of directories that contain changes
    agg: HashMap<String, char>,
    /// untracked/ignored directories reported as a whole: everything below inherits the status
    whole_dirs: HashSet<String>,
}

fn prio(c: char) -> u8 {
    match c {
        'U' => 5,
        'D' => 4,
        'M' | 'A' => 3,
        '?' => 2,
        _ => 1,
    }
}

impl StatusMap {
    fn put(&mut self, rel: &str, c: char, whole_dir: bool) {
        let c = if matches!(c, 'R' | 'C' | 'T') { 'M' } else { c };
        self.exact.insert(rel.to_string(), c);
        if whole_dir {
            self.whole_dirs.insert(rel.to_string());
        }
        let mut cur = rel;
        while let Some(i) = cur.rfind('/') {
            cur = &cur[..i];
            let e = self.agg.entry(cur.to_string()).or_insert(c);
            if prio(c) > prio(*e) {
                *e = c;
            }
        }
    }

    fn lookup(&self, rel: &str) -> Option<char> {
        let mut cur = rel;
        loop {
            if self.whole_dirs.contains(cur) {
                return self.exact.get(cur).copied();
            }
            match cur.rfind('/') {
                Some(i) => cur = &cur[..i],
                None => break,
            }
        }
        self.exact.get(rel).or_else(|| self.agg.get(rel)).copied()
    }
}

fn status_map(st: &State, idx: usize, root: &Root) -> StatusMap {
    let mut map = StatusMap::default();
    if !has_git_ancestor(&root.path) {
        return map;
    }
    let Ok((_, prefix)) = git_top(st, idx, root) else { return map };
    let Ok(o) = git_run(st, root, &["status", "--porcelain=v2", "-z", "--ignore-submodules=all", "--untracked-files=normal", "--ignored=traditional", "--", "."], 8 * 1024 * 1024) else { return map };
    if o.code != 0 {
        return map;
    }
    let s = gitx::parse_status(&o.stdout);
    let rel_of = |p: &str| strip_prefix_path(&prefix, p.trim_end_matches('/'));
    for (p, c, _) in s.staged.iter().chain(s.unstaged.iter()) {
        if let Some(r) = rel_of(p) {
            map.put(&r, *c, false);
        }
    }
    for p in &s.conflicted {
        if let Some(r) = rel_of(p) {
            map.put(&r, 'U', false);
        }
    }
    for p in &s.untracked {
        if let Some(r) = rel_of(p) {
            map.put(&r, '?', p.ends_with('/'));
        }
    }
    for p in &s.ignored {
        if let Some(r) = rel_of(p) {
            map.put(&r, '!', p.ends_with('/'));
        }
    }
    map
}

pub fn tree(st: &State, req: &Request) -> R {
    let (idx, root) = root_of(st, req)?;
    let rel = req.q("path").unwrap_or("");
    let dir = sec::resolve(root, rel, st.allow_secrets)?;
    if !dir.is_dir() {
        return Err(ApiErr::new(400, "not a directory"));
    }
    let rd = std::fs::read_dir(&dir).map_err(|_| ApiErr::new(403, "cannot list directory"))?;
    let map = status_map(st, idx, root);
    let base = rel.trim_end_matches('/');
    let mut entries: Vec<(bool, String, Value)> = Vec::new();
    let mut truncated = false;
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let erel = if base.is_empty() { name.clone() } else { format!("{base}/{name}") };
        if sec::blocked_rel(&erel, st.allow_secrets) {
            continue; // hidden (names and multi-component locations such as .config/gh)
        }
        if entries.len() >= TREE_MAX {
            truncated = true;
            break;
        }
        let Ok(meta) = e.metadata() else { continue };
        let link = sys::is_link(&meta);
        let is_dir = meta.is_dir() && !link;
        let git = map.lookup(&erel).map(|c| c.to_string());
        let v = json!({ "name": name, "kind": if is_dir { "dir" } else { "file" }, "size": if is_dir { 0 } else { meta.len() }, "mtime": mtime_secs(&meta), "git": git, "link": link });
        entries.push((is_dir, name.to_lowercase(), v));
    }
    entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    ok(json!({ "entries": entries.into_iter().map(|e| e.2).collect::<Vec<_>>(), "truncated": truncated }))
}

// ---------------------------------------------------------------- file

fn ext_of(name: &str) -> String {
    Path::new(name).extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

pub fn image_mime(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "svg" => "image/svg+xml",
        _ => return None,
    })
}

fn is_sqlite_ext(ext: &str) -> bool {
    matches!(ext, "db" | "sqlite" | "sqlite3" | "db3")
}

pub fn language_of(name: &str, ext: &str) -> Option<&'static str> {
    let lname = name.to_ascii_lowercase();
    if lname == "dockerfile" {
        return Some("dockerfile");
    }
    if lname == "makefile" {
        return Some("makefile");
    }
    Some(match ext {
        "rs" => "rust",
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "json" | "jsonc" => "json",
        "py" => "python",
        "go" => "go",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" => "cpp",
        "cs" => "csharp",
        "java" => "java",
        "html" | "htm" | "xhtml" => "html",
        "css" | "scss" => "css",
        "sh" | "bash" | "zsh" => "bash",
        "ps1" | "psm1" => "powershell",
        "php" => "php",
        "rb" => "ruby",
        "lua" => "lua",
        "yml" | "yaml" => "yaml",
        "toml" => "toml",
        "md" | "markdown" | "mdown" => "markdown",
        "xml" | "svg" | "xaml" | "csproj" => "xml",
        "ini" | "cfg" | "conf" => "ini",
        "sql" => "sql",
        "txt" | "log" => "text",
        _ => return None,
    })
}

enum Decoded {
    Utf8 { skip: u64 },
    Wide(Vec<u8>),
}

/// Stream through `r`, keeping lines `from..from+count` (1-based); returns (lines, total line count).
/// Memory is bounded by the window and LINE_KEEP_BYTES per line.
fn scan_lines<Rd: Read>(mut r: Rd, from: usize, count: usize) -> (Vec<Vec<u8>>, usize) {
    let mut out: Vec<Vec<u8>> = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut cur: Vec<u8> = Vec::new();
    let mut cur_total = 0usize;
    let mut idx = 0usize; // completed lines
    let wanted = |i: usize| i + 1 >= from && i + 1 < from.saturating_add(count);
    loop {
        let n = match r.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let mut s = 0;
        for nl in memchr::memchr_iter(b'\n', &buf[..n]) {
            let seg = &buf[s..nl];
            if wanted(idx) {
                if cur.len() < LINE_KEEP_BYTES {
                    let room = LINE_KEEP_BYTES - cur.len();
                    cur.extend_from_slice(&seg[..seg.len().min(room)]);
                }
                if cur.last() == Some(&b'\r') {
                    cur.pop();
                }
                out.push(std::mem::take(&mut cur));
            }
            cur.clear();
            cur_total = 0;
            idx += 1;
            s = nl + 1;
        }
        let seg = &buf[s..n];
        cur_total += seg.len();
        if wanted(idx) && cur.len() < LINE_KEEP_BYTES {
            let room = LINE_KEEP_BYTES - cur.len();
            cur.extend_from_slice(&seg[..seg.len().min(room)]);
        }
    }
    if cur_total > 0 {
        if wanted(idx) {
            if cur.last() == Some(&b'\r') {
                cur.pop();
            }
            out.push(std::mem::take(&mut cur));
        }
        idx += 1;
    }
    (out, idx)
}

fn eol_of(sample: &[u8]) -> &'static str {
    let (mut crlf, mut lf, mut cr) = (0, 0, 0);
    let mut i = 0;
    while i < sample.len() {
        match sample[i] {
            b'\r' if sample.get(i + 1) == Some(&b'\n') => {
                crlf += 1;
                i += 1;
            }
            b'\r' => cr += 1,
            b'\n' => lf += 1,
            _ => {}
        }
        i += 1;
    }
    match (crlf > 0, lf > 0, cr > 0) {
        (false, false, false) => "none",
        (true, false, false) => "crlf",
        (false, true, false) => "lf",
        (false, false, true) => "cr",
        _ => "mixed",
    }
}

fn decode_wide(bytes: &[u8], le: bool) -> Vec<u8> {
    let units: Vec<u16> = bytes.chunks_exact(2).map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) }).collect();
    String::from_utf16_lossy(&units).into_bytes()
}

pub fn file(st: &State, req: &Request) -> R {
    let (_, root) = root_of(st, req)?;
    let rel = req.q("path").unwrap_or("");
    let (mut f, path) = sec::open_file(root, rel, st.allow_secrets)?;
    let meta = f.metadata().map_err(|_| ApiErr::new(404, "cannot stat"))?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = ext_of(&name);
    let size = meta.len();
    let mtime = mtime_secs(&meta);
    let base = |kind: &str| json!({ "kind": kind, "name": name, "size": size, "mtime": mtime, "language": Value::Null });
    if image_mime(&ext).is_some() {
        return ok(base("image"));
    }
    if is_sqlite_ext(&ext) || nib_sqlite::is_sqlite_file(&path) {
        return ok(base("sqlite"));
    }
    // big text scans (up to 256 MB) and UTF-16 decodes (8 MB) are bounded in number
    let _heavy = if size > HEAVY_FILE_BYTES { Some(Slot::acquire(&st.heavy_jobs, 2).ok_or_else(busy)?) } else { None };
    let mut head = vec![0u8; 64 * 1024];
    let n = f.read(&mut head).unwrap_or(0);
    head.truncate(n);
    let dec = if head.starts_with(&[0xEF, 0xBB, 0xBF]) {
        Some(("utf-8-bom", Decoded::Utf8 { skip: 3 }))
    } else if head.starts_with(&[0xFF, 0xFE]) || head.starts_with(&[0xFE, 0xFF]) {
        let le = head[0] == 0xFF;
        if size > UTF16_MAX_SIZE {
            None
        } else {
            f.seek(SeekFrom::Start(2)).ok();
            let mut all = Vec::new();
            (&mut f).take(UTF16_MAX_SIZE).read_to_end(&mut all).ok();
            Some((if le { "utf-16le" } else { "utf-16be" }, Decoded::Wide(decode_wide(&all, le))))
        }
    } else if head[..head.len().min(8192)].contains(&0) {
        None
    } else {
        let enc = match std::str::from_utf8(&head) {
            Ok(_) => "utf-8",
            Err(e) if e.error_len().is_none() => "utf-8", // only a cut multi-byte tail
            Err(_) => "utf-8 (invalid bytes replaced)",
        };
        Some((enc, Decoded::Utf8 { skip: 0 }))
    };
    let Some((encoding, dec)) = dec.filter(|_| size <= TEXT_MAX_SIZE) else {
        return ok(base("binary"));
    };
    let from = num(req, "from", 1, 1, usize::MAX / 2);
    let count = num(req, "count", 500, 1, PAGE_MAX_LINES);
    let eol_sample: Vec<u8>;
    // whole decoded text for highlighting with full-file context (same limit as the desktop tree-sitter path)
    let mut whole: Option<String> = None;
    let (raw_lines, total) = match dec {
        Decoded::Utf8 { skip } => {
            if size <= nib_hl::TS_LIMIT as u64 {
                if let Ok((mut g, _)) = sec::open_file(root, rel, st.allow_secrets) {
                    let mut all = Vec::new();
                    if (&mut g).take(nib_hl::TS_LIMIT as u64 + 1).read_to_end(&mut all).is_ok() && all.len() <= nib_hl::TS_LIMIT {
                        whole = Some(String::from_utf8_lossy(&all[(skip as usize).min(all.len())..]).into_owned());
                    }
                }
            }
            eol_sample = head.clone();
            f.seek(SeekFrom::Start(skip)).map_err(|_| ApiErr::new(500, "seek failed"))?;
            scan_lines(f, from, count)
        }
        Decoded::Wide(bytes) => {
            eol_sample = bytes[..bytes.len().min(65536)].to_vec();
            scan_lines(std::io::Cursor::new(bytes), from, count)
        }
    };
    let mut lines: Vec<String> = Vec::new();
    let mut bytes = 0usize;
    for l in raw_lines {
        let s = cut_chars(&String::from_utf8_lossy(&l), LINE_MAX_CHARS);
        bytes += s.len() + 2;
        if bytes > PAGE_MAX_BYTES && !lines.is_empty() {
            break;
        }
        lines.push(s);
    }
    let structured = nib_md::detect_kind(Path::new(&name));
    let kind = match ext.as_str() {
        "md" | "markdown" | "mdown" => "markdown",
        "html" | "htm" | "xhtml" => "html",
        _ => match structured {
            Some(nib_md::Structured::Csv | nib_md::Structured::Tsv) => "csv",
            Some(nib_md::Structured::Mermaid) | None => "text",
            Some(_) => "tree",
        },
    };
    let truncated = !lines.is_empty() && from + lines.len() <= total;
    let mut v = base(kind);
    v["language"] = json!(language_of(&name, &ext));
    v["lineCount"] = json!(total);
    v["from"] = json!(from);
    v["hl"] = crate::synhl::page(&name, whole.as_deref(), from - 1, &lines);
    v["lines"] = json!(lines);
    v["truncated"] = json!(truncated);
    v["eol"] = json!(eol_of(&eol_sample));
    v["encoding"] = json!(encoding);
    if matches!(kind, "csv" | "tree") {
        v["format"] = json!(structured.map(format_name));
    }
    ok(v)
}

// ---------------------------------------------------------------- structured (csv / json / yaml / toml)

const STRUCT_MAX: usize = 5 * 1024 * 1024;
const STRUCT_RESP_MAX: usize = 2 * 1024 * 1024;
const CSV_PAGE_DEFAULT: usize = 200;
const CSV_PAGE_MAX: usize = 1000;
const TREE_EAGER_DEPTH: usize = 6;
const TREE_EAGER_NODES: usize = 5000;
const TREE_CHILD_PAGE: usize = 1000;

fn format_name(k: nib_md::Structured) -> &'static str {
    use nib_md::Structured as S;
    match k {
        S::Csv => "csv",
        S::Tsv => "tsv",
        S::Json => "json",
        S::Jsonc => "jsonc",
        S::JsonLines => "jsonl",
        S::Yaml => "yaml",
        S::Toml => "toml",
        S::Mermaid => "mermaid",
    }
}

struct Budget {
    nodes: usize,
    bytes: usize,
}

fn kind_name(k: nib_md::Kind) -> &'static str {
    use nib_md::Kind as K;
    match k {
        K::Null => "null",
        K::Bool => "bool",
        K::Num => "num",
        K::Str => "str",
        K::Array => "array",
        K::Object => "object",
    }
}

/// One node as JSON. Containers deeper than `depth` levels, or past the node/byte budget, are sent as
/// `{lazy:true}` stubs; children lists are cut at TREE_CHILD_PAGE (`n` still holds the real length).
fn node_json(n: &nib_md::Node, depth: usize, b: &mut Budget) -> Value {
    b.nodes += 1;
    b.bytes += n.preview.len() + n.path.len() + n.key.as_ref().map_or(0, |k| k.len()) + 48;
    let mut o = json!({ "k": n.key, "t": kind_name(n.kind), "v": n.preview, "n": n.len, "p": n.path });
    if n.is_container() && !n.children.is_empty() {
        if depth == 0 || b.nodes >= TREE_EAGER_NODES || b.bytes >= STRUCT_RESP_MAX {
            o["lazy"] = json!(true);
        } else {
            let c: Vec<Value> = n.children.iter().take(TREE_CHILD_PAGE).map(|c| node_json(c, depth - 1, b)).collect();
            o["c"] = Value::Array(c);
        }
    }
    o
}

fn find_node<'a>(root: &'a nib_md::Node, ptr: &str) -> Option<&'a nib_md::Node> {
    let mut cur = root;
    while cur.path != ptr {
        cur = cur.children.iter().find(|c| ptr == c.path || (ptr.starts_with(&c.path) && ptr.as_bytes().get(c.path.len()) == Some(&b'/')))?;
    }
    Some(cur)
}

// ---- parsed-result cache: lazy expands / pages must not re-parse a multi-MB file every time
const SC_ENTRIES: usize = 4;
const SC_BUDGET: usize = 64 * 1024 * 1024;

pub enum Parsed {
    Csv(nib_md::Table),
    Tree(nib_md::Tree),
}

struct ScEntry {
    path: PathBuf,
    mtime: Option<SystemTime>,
    size: u64,
    parsed: Arc<Parsed>,
    cost: usize,
}

/// LRU (front = most recent) keyed by (canonical path, mtime, size); a changed mtime/size is a miss.
#[derive(Default)]
pub struct StructCache(Vec<ScEntry>);

impl StructCache {
    fn get(&mut self, path: &Path, mtime: Option<SystemTime>, size: u64) -> Option<Arc<Parsed>> {
        self.0.retain(|e| e.path != path || (e.mtime == mtime && e.size == size)); // stale versions dropped
        let i = self.0.iter().position(|e| e.path == path)?;
        let e = self.0.remove(i);
        let p = e.parsed.clone();
        self.0.insert(0, e);
        Some(p)
    }
    fn put(&mut self, path: PathBuf, mtime: Option<SystemTime>, size: u64, parsed: Arc<Parsed>, cost: usize) {
        self.0.retain(|e| e.path != path);
        if cost > SC_BUDGET {
            return;
        }
        self.0.insert(0, ScEntry { path, mtime, size, parsed, cost });
        self.0.truncate(SC_ENTRIES);
        while self.0.iter().map(|e| e.cost).sum::<usize>() > SC_BUDGET {
            self.0.pop();
        }
    }
}

fn parsed_cost(p: &Parsed) -> usize {
    match p {
        Parsed::Csv(t) => t.rows.iter().map(|r| r.iter().map(|c| c.len() + 32).sum::<usize>() + 24).sum::<usize>() + 1024,
        Parsed::Tree(t) => t.root.flatten().iter().map(|n| n.preview.len() + n.path.len() + n.key.as_ref().map_or(0, |k| k.len()) + 120).sum::<usize>() + 1024,
    }
}

pub fn structured(st: &State, req: &Request) -> R {
    let (_, root) = root_of(st, req)?;
    let rel = req.q("path").unwrap_or("");
    let (f, path) = sec::open_file(root, rel, st.allow_secrets)?;
    let kind = nib_md::detect_kind(&path).filter(|k| *k != nib_md::Structured::Mermaid).ok_or_else(|| ApiErr::new(415, "not a CSV/TSV/JSON/YAML/TOML file"))?;
    let md = f.metadata().map_err(|_| ApiErr::new(500, "stat failed"))?;
    let (mtime, size) = (md.modified().ok(), md.len());
    let over = size > STRUCT_MAX as u64;
    let format = format_name(kind);
    let is_csv = matches!(kind, nib_md::Structured::Csv | nib_md::Structured::Tsv);
    let cached = st.struct_cache.lock().ok().and_then(|mut c| c.get(&path, mtime, size));
    let parsed = match cached {
        Some(p) => p,
        None => {
            let _slot = Slot::acquire(&st.heavy_jobs, 2).ok_or_else(busy)?;
            let mut buf = Vec::new();
            f.take(STRUCT_MAX as u64 + 1).read_to_end(&mut buf).map_err(|_| ApiErr::new(500, "read failed"))?;
            let text = String::from_utf8_lossy(&buf);
            let p = if is_csv {
                let delim = if kind == nib_md::Structured::Tsv { Some(b'\t') } else { None };
                Parsed::Csv(nib_md::parse_csv(&text, &nib_md::CsvOpts { delim, has_header: None }))
            } else {
                Parsed::Tree(nib_md::parse_tree(kind, &text).ok_or_else(|| ApiErr::new(415, "not a tree format"))?)
            };
            let cost = parsed_cost(&p);
            let p = Arc::new(p);
            if let Ok(mut c) = st.struct_cache.lock() {
                c.put(path.clone(), mtime, size, p.clone(), cost);
            }
            p
        }
    };
    if let Parsed::Csv(t) = &*parsed {
        let from = num(req, "from", 0, 0, usize::MAX / 2);
        let count = num(req, "count", CSV_PAGE_DEFAULT, 1, CSV_PAGE_MAX);
        let mut bytes = 0usize;
        let mut rows: Vec<Value> = Vec::new();
        for r in t.rows.iter().skip(from).take(count) {
            bytes += r.iter().map(|c| c.len() + 3).sum::<usize>();
            if bytes > STRUCT_RESP_MAX && !rows.is_empty() {
                break;
            }
            rows.push(json!(r));
        }
        return ok(json!({
            "format": format, "headers": t.headers, "rows": rows, "from": from, "cols": t.cols, "total": t.rows.len(),
            "truncated": t.truncated || over, "delim": (t.delim as char).to_string(),
        }));
    }
    let Parsed::Tree(tree) = &*parsed else { return Err(ApiErr::new(415, "not a tree format")) };
    let error = tree.error.as_ref().map(|e| json!({ "line": e.line, "col": e.col, "msg": cut_chars(&e.msg, 300) }));
    let mut b = Budget { nodes: 0, bytes: 0 };
    if let Some(ptr) = req.q("node") {
        let n = find_node(&tree.root, ptr).ok_or_else(|| ApiErr::new(404, "no such node"))?;
        let from = num(req, "from", 0, 0, usize::MAX / 2);
        let c: Vec<Value> = n.children.iter().skip(from).take(TREE_CHILD_PAGE).map(|c| node_json(c, TREE_EAGER_DEPTH, &mut b)).collect();
        return ok(json!({ "format": format, "p": n.path, "from": from, "total": n.children.len(), "c": c }));
    }
    ok(json!({ "format": format, "truncated": tree.truncated || over, "error": error, "root": node_json(&tree.root, TREE_EAGER_DEPTH, &mut b) }))
}

// ---------------------------------------------------------------- raw

pub fn raw(st: &State, req: &Request) -> R {
    let (_, root) = root_of(st, req)?;
    let rel = req.q("path").unwrap_or("");
    let (f, canon) = sec::open_file(root, rel, st.allow_secrets)?;
    // the MIME decision uses the canonical name of the file actually opened, not the requested spelling
    let ext = ext_of(&canon.to_string_lossy());
    let Some(mime) = image_mime(&ext) else { return Err(ApiErr::new(415, "only images are served raw")) };
    let len = f.metadata().map_err(|_| ApiErr::new(404, "cannot stat"))?.len();
    if len > RAW_MAX {
        return Err(ApiErr::new(413, "image too large"));
    }
    let mut r = Response { status: 200, headers: vec![("Content-Type".into(), mime.into()), ("Content-Disposition".into(), "inline".into())], body: Body::File(f, len) };
    if ext == "svg" {
        r = r.header("Content-Security-Policy", SVG_CSP);
    }
    Ok(r)
}

// ---------------------------------------------------------------- render

fn inlines_json(v: &[nib_md::Inline], ctx: &RenderCtx) -> Value {
    Value::Array(v.iter().map(|i| inline_json(i, ctx)).collect())
}

fn inline_json(i: &nib_md::Inline, ctx: &RenderCtx) -> Value {
    use nib_md::Inline as I;
    match i {
        I::Text(t) => json!({ "t": "text", "text": t }),
        I::Code(t) => json!({ "t": "code", "text": t }),
        I::Emph(c) => json!({ "t": "emph", "children": inlines_json(c, ctx) }),
        I::Strong(c) => json!({ "t": "strong", "children": inlines_json(c, ctx) }),
        I::Strike(c) => json!({ "t": "strike", "children": inlines_json(c, ctx) }),
        I::Link { href, children } => {
            let lower = href.trim().to_ascii_lowercase();
            let h = if lower.starts_with("http://") || lower.starts_with("https://") { Value::String(href.trim().to_string()) } else { Value::Null };
            json!({ "t": "link", "href": h, "children": inlines_json(children, ctx) })
        }
        I::Image { src, alt } => {
            let (s, r) = ctx.rewrite(src);
            json!({ "t": "image", "src": s, "remote": r, "alt": alt })
        }
        I::Break => json!({ "t": "break" }),
    }
}

fn blocks_json(v: &[nib_md::Block], ctx: &RenderCtx) -> Value {
    Value::Array(v.iter().map(|b| block_json(b, ctx)).collect())
}

fn block_json(b: &nib_md::Block, ctx: &RenderCtx) -> Value {
    use nib_md::Block as B;
    match b {
        B::Heading { level, inlines, line } => json!({ "t": "heading", "level": level, "inlines": inlines_json(inlines, ctx), "line": line }),
        B::Para { inlines, line } => json!({ "t": "para", "inlines": inlines_json(inlines, ctx), "line": line }),
        B::Code { lang, text, line } => json!({ "t": "code", "lang": lang, "text": text, "line": line }),
        B::Quote(c) => json!({ "t": "quote", "blocks": blocks_json(c, ctx) }),
        B::List { ordered, start, items, line } => {
            let items: Vec<Value> = items.iter().map(|it| json!({ "checked": it.checked, "blocks": blocks_json(&it.blocks, ctx) })).collect();
            json!({ "t": "list", "ordered": ordered, "start": start, "items": items, "line": line })
        }
        B::Table { align, head, rows, line } => {
            let al: Vec<&str> = align
                .iter()
                .map(|a| match a {
                    nib_md::Align::None => "none",
                    nib_md::Align::Left => "left",
                    nib_md::Align::Center => "center",
                    nib_md::Align::Right => "right",
                })
                .collect();
            let head: Vec<Value> = head.iter().map(|c| inlines_json(c, ctx)).collect();
            let rows: Vec<Value> = rows.iter().map(|r| Value::Array(r.iter().map(|c| inlines_json(c, ctx)).collect())).collect();
            json!({ "t": "table", "align": al, "head": head, "rows": rows, "line": line })
        }
        B::Rule => json!({ "t": "rule" }),
        B::Image { src, alt, title } => {
            let (s, r) = ctx.rewrite(src);
            json!({ "t": "image", "src": s, "remote": r, "alt": alt, "title": title })
        }
    }
}

struct RenderCtx<'a> {
    base_dir: PathBuf,
    root: &'a Root,
    allow_secrets: bool,
}

impl RenderCtx<'_> {
    /// (src, remote): local images become /raw URLs, remote ones are never loaded (link placeholder).
    fn rewrite(&self, src: &str) -> (Value, Value) {
        match nib_md::safe_local_path(&self.base_dir, src) {
            Some(nib_md::Resolved::Remote(u)) => (Value::Null, Value::String(u)),
            Some(nib_md::Resolved::Local(p)) => {
                let p = sec::strip_verbatim(p);
                let ext = ext_of(&p.to_string_lossy());
                let Some(rel) = sec::rel_of(self.root, &p) else { return (Value::Null, Value::Null) };
                if image_mime(&ext).is_none() || sec::blocked_rel(&rel, self.allow_secrets) {
                    return (Value::Null, Value::Null);
                }
                (Value::String(format!("/raw?root={}&path={}", self.root.id, pct_encode(&rel))), Value::Null)
            }
            None => (Value::Null, Value::Null),
        }
    }
}

pub fn render(st: &State, req: &Request) -> R {
    let (_, root) = root_of(st, req)?;
    let rel = req.q("path").unwrap_or("");
    let (f, path) = sec::open_file(root, rel, st.allow_secrets)?;
    let ext = ext_of(&path.to_string_lossy());
    let is_html = matches!(ext.as_str(), "html" | "htm" | "xhtml");
    if !is_html && !matches!(ext.as_str(), "md" | "markdown" | "mdown") {
        return Err(ApiErr::new(415, "not a markdown or html file"));
    }
    let mut buf = Vec::new();
    f.take(RENDER_MAX as u64 + 1).read_to_end(&mut buf).map_err(|_| ApiErr::new(500, "read failed"))?;
    let cut = buf.len() > RENDER_MAX;
    buf.truncate(RENDER_MAX);
    let text = String::from_utf8_lossy(&buf);
    let doc = if is_html { nib_md::parse_html(&text) } else { nib_md::parse_markdown(&text) };
    let ctx = RenderCtx { base_dir: path.parent().unwrap_or(&root.path).to_path_buf(), root, allow_secrets: st.allow_secrets };
    ok(json!({ "title": doc.title, "truncated": doc.truncated || cut, "blocks": blocks_json(&doc.blocks, &ctx) }))
}

// ---------------------------------------------------------------- git: changes, diff, log, commit

fn pair_list(prefix: &str, v: &[(String, char, Option<String>)], allow: bool) -> Vec<Value> {
    v.iter()
        .filter_map(|(p, c, old)| {
            let rel = strip_prefix_path(prefix, p)?;
            if sec::blocked_rel(&rel, allow) {
                return None;
            }
            let mut o = json!({ "path": rel, "status": c.to_string() });
            if let Some(old) = old.as_ref().and_then(|o| strip_prefix_path(prefix, o)) {
                if !sec::blocked_rel(&old, allow) {
                    o["oldPath"] = json!(old);
                }
            }
            Some(o)
        })
        .take(TREE_MAX)
        .collect()
}

pub fn changes(st: &State, req: &Request) -> R {
    let (idx, root) = root_of(st, req)?;
    let (_, prefix) = git_top(st, idx, root)?;
    let o = git_run(st, root, &["status", "--porcelain=v2", "--branch", "-z", "--ignore-submodules=all", "--untracked-files=normal", "--ignored=no", "--", "."], 8 * 1024 * 1024)?;
    if o.code != 0 {
        return Err(gitx::err_of(&o));
    }
    let s = gitx::parse_status(&o.stdout);
    let strip = |v: &[String]| -> Vec<String> { v.iter().filter_map(|p| strip_prefix_path(&prefix, p)).filter(|p| !sec::blocked_rel(p, st.allow_secrets)).take(TREE_MAX).collect() };
    ok(json!({
        "branch": s.branch, "ahead": s.ahead, "behind": s.behind,
        "staged": pair_list(&prefix, &s.staged, st.allow_secrets),
        "unstaged": pair_list(&prefix, &s.unstaged, st.allow_secrets),
        "untracked": strip(&s.untracked),
        "conflicted": strip(&s.conflicted),
        "truncated": o.truncated,
    }))
}

fn diff_value(raw: Vec<u8>, truncated: bool, allow: bool) -> Value {
    let was_cut = truncated || raw.len() > DIFF_CAP;
    let raw = gitx::cut_at_line(raw, DIFF_CAP);
    let text = gitx::filter_diff(&String::from_utf8_lossy(&raw), allow);
    let (a, d, bin) = gitx::diff_stats(&text);
    let hl = crate::synhl::diff(&text);
    json!({ "unified": text, "binary": bin, "truncated": was_cut, "additions": a, "deletions": d, "hl": hl })
}

/// `context=all`: the whole file as context. Larger than DIFF_CAP falls back to 3 lines (`fullTooLarge`).
const FULL_CTX: &str = "-U2097152";

/// Runs a diff whose context argument is `FULL_CTX` or `-U<n>`; a too-large whole-file diff is rerun with `-U3`.
/// Returns the output and whether it fell back.
fn diff_run(st: &State, root: &Root, args: &[&str]) -> Result<(gitx::GitOut, bool), ApiErr> {
    let o = git_run(st, root, args, DIFF_CAP + 1)?;
    if args.contains(&FULL_CTX) && (o.truncated || o.stdout.len() > DIFF_CAP) {
        let small: Vec<&str> = args.iter().map(|a| if *a == FULL_CTX { "-U3" } else { *a }).collect();
        return Ok((git_run(st, root, &small, DIFF_CAP + 1)?, true));
    }
    Ok((o, false))
}

fn diff_response(raw: Vec<u8>, truncated: bool, allow: bool, fell: bool) -> R {
    let mut v = diff_value(raw, truncated, allow);
    if fell {
        v["fullTooLarge"] = json!(true);
    }
    ok(v)
}

/// Working-tree / index diffs of one path, with the hashes write mode needs (edit mode only; not for whole-file
/// diffs, whose single hunk is not what the hunk actions rebuild).
fn diff_for_edit(st: &State, root: &Root, path: &str, raw: Vec<u8>, truncated: bool, full: bool, fell: bool) -> R {
    let mut v = diff_value(raw, truncated, st.allow_secrets);
    if st.edit.enabled && !full {
        crate::edit::augment_diff(root, path, &mut v);
    }
    if fell {
        v["fullTooLarge"] = json!(true);
    }
    ok(v)
}

/// Pinned diff settings: user config (`diff.noprefix`, `diff.mnemonicPrefix`, `diff.relative`, ...) must not change
/// the header paths the UI parses or the hunk patches write mode rebuilds from this output.
pub(crate) const DIFF_FLAGS: [&str; 7] = ["--no-ext-diff", "--no-textconv", "--no-color", "--ignore-submodules=all", "--src-prefix=a/", "--dst-prefix=b/", "--no-relative"];

pub fn diff(st: &State, req: &Request) -> R {
    let (idx, root) = root_of(st, req)?;
    git_top(st, idx, root)?;
    let full = req.q("context") == Some("all");
    let ctx = if full { FULL_CTX.to_string() } else { format!("-U{}", num(req, "context", 3, 0, 50)) };
    if let Some(h) = req.q("commit") {
        let full = resolve_commit(st, root, h)?;
        let h = full.as_str();
        let path = match req.q("path") {
            Some(p) if !p.is_empty() => git_path(st, p)?,
            _ => ".",
        };
        let mut args = vec!["show", "--format=", "--first-parent", "-m"];
        args.extend(DIFF_FLAGS);
        args.extend([ctx.as_str(), h, "--", path]);
        let (o, fell) = diff_run(st, root, &args)?;
        if o.code != 0 {
            return Err(gitx::err_of(&o));
        }
        return diff_response(o.stdout, o.truncated, st.allow_secrets, fell);
    }
    if let (Some(b), Some(hd)) = (req.q("base"), req.q("head")) {
        let spec = range_spec(st, root, b, hd, req.q("mode") == Some("fork"))?;
        let path = match req.q("path") {
            Some(p) if !p.is_empty() => git_path(st, p)?,
            _ => ".",
        };
        let mut args = vec!["diff"];
        args.extend(DIFF_FLAGS);
        args.push(ctx.as_str());
        args.extend(spec.args.iter().map(|x| x.as_str()));
        args.extend(["--", path]);
        let (o, fell) = diff_run(st, root, &args)?;
        if o.code != 0 {
            return Err(gitx::err_of(&o));
        }
        return diff_response(o.stdout, o.truncated, st.allow_secrets, fell);
    }
    if req.q("base").is_some() || req.q("head").is_some() {
        return Err(ApiErr::new(400, "base and head go together"));
    }
    let path = git_path(st, req.q("path").unwrap_or(""))?;
    let staged = flag(req, "staged");
    let mut args = vec!["diff"];
    if staged {
        args.push("--cached");
    }
    args.extend(DIFF_FLAGS);
    args.extend([ctx.as_str(), "--", path]);
    let (o, fell) = diff_run(st, root, &args)?;
    if o.code != 0 {
        return Err(gitx::err_of(&o));
    }
    if o.stdout.is_empty() && !staged {
        // untracked file: show it as all-added (compare against nothing)
        let tracked = git_run(st, root, &["ls-files", "--error-unmatch", "--", path], 4096)?;
        if tracked.code != 0 {
            if let Ok(f) = sec::resolve(root, path, st.allow_secrets) {
                if f.is_file() {
                    let fs = f.to_string_lossy().into_owned();
                    let mut a = vec!["diff", "--no-index"];
                    a.extend(DIFF_FLAGS);
                    a.extend([ctx.as_str(), "--", "/dev/null", fs.as_str()]);
                    let (o2, fell2) = diff_run(st, root, &a)?;
                    if o2.code > 1 {
                        return Err(gitx::err_of(&o2));
                    }
                    let text = String::from_utf8_lossy(&o2.stdout).replace(&fs.replace('\\', "/"), path);
                    return diff_for_edit(st, root, path, text.into_bytes(), o2.truncated, full, fell2);
                }
            }
        }
    }
    diff_for_edit(st, root, path, o.stdout, o.truncated, full, fell)
}

pub fn log(st: &State, req: &Request) -> R {
    let (idx, root) = root_of(st, req)?;
    git_top(st, idx, root)?;
    let n = num(req, "n", 50, 1, 200).to_string();
    let skip = num(req, "skip", 0, 0, 1_000_000).to_string();
    let path = match req.q("path") {
        Some(p) if !p.is_empty() => git_path(st, p)?,
        _ => ".",
    };
    let at = match req.q("ref") {
        Some(r) if !r.is_empty() => Some(resolve_ref(st, root, r)?),
        _ => None,
    };
    let mut args = vec!["log", "--no-color", "--no-show-signature", "-n", n.as_str(), "--skip", skip.as_str(), "--format=%H%x1f%an%x1f%aI%x1f%s%x1e"];
    if let Some(h) = at.as_deref() {
        args.push(h);
    }
    args.extend(["--", path]);
    let o = git_run(st, root, &args, 2 * 1024 * 1024)?;
    if o.code != 0 {
        // an empty repository has no commits yet
        if o.stderr.contains("does not have any commits") {
            return ok(json!({ "commits": [] }));
        }
        return Err(gitx::err_of(&o));
    }
    let text = String::from_utf8_lossy(&o.stdout);
    let commits: Vec<Value> = text
        .split('\x1e')
        .filter_map(|rec| {
            let rec = rec.trim_matches(|c| c == '\n' || c == '\r');
            let mut f = rec.split('\x1f');
            let hash = f.next()?;
            if !gitx::valid_hash(hash) {
                return None;
            }
            Some(json!({ "hash": hash, "short": &hash[..hash.len().min(8)], "author": f.next()?, "date": f.next()?, "subject": cut_chars(f.next()?, 300) }))
        })
        .collect();
    ok(json!({ "commits": commits }))
}

/// Local and remote branches plus the current one (read-only; never switches anything).
pub fn branches(st: &State, req: &Request) -> R {
    let (idx, root) = root_of(st, req)?;
    git_top(st, idx, root)?;
    let o = git_run(st, root, &["for-each-ref", "--sort=refname", "--format=%(refname)%09%(objectname)", "refs/heads", "refs/remotes"], 512 * 1024)?;
    if o.code != 0 {
        return Err(gitx::err_of(&o));
    }
    let (local, remote) = parse_branches(&String::from_utf8_lossy(&o.stdout));
    let cur = git_run(st, root, &["symbolic-ref", "-q", "--short", "HEAD"], 4096)?;
    let current = if cur.code == 0 { Some(String::from_utf8_lossy(&cur.stdout).trim().to_string()).filter(|s| !s.is_empty()) } else { None };
    let mk = |v: Vec<(String, String)>| -> Vec<Value> { v.into_iter().take(1000).map(|(n, h)| json!({ "name": n, "hash": h, "short": &h[..h.len().min(8)] })).collect() };
    ok(json!({ "current": current, "local": mk(local), "remote": mk(remote) }))
}

/// A compare of `base` with `head` (`head` = `worktree`: the files on disk): resolved hashes and the `git diff` revision args.
struct RangeSpec {
    base: String,
    head: Option<String>,
    /// `base...head` was used (only what head changed since the fork); false = every difference (`base head`).
    fork: bool,
    /// `fork` was asked but the two share no history, so every difference is shown.
    fell: bool,
    args: Vec<String>,
}

fn range_spec(st: &State, root: &Root, base: &str, head: &str, fork: bool) -> Result<RangeSpec, ApiErr> {
    let bf = resolve_ref(st, root, base)?;
    let hf = if head == "worktree" { None } else { Some(resolve_ref(st, root, head)?) };
    let mut used = fork && hf.is_some();
    if let (true, Some(h)) = (used, &hf) {
        let o = git_run(st, root, &["merge-base", bf.as_str(), h.as_str()], 4096)?;
        used = o.code == 0 && !o.stdout.is_empty();
    }
    let args = match &hf {
        Some(h) if used => vec![format!("{bf}...{h}")],
        Some(h) => vec![bf.clone(), h.clone()],
        None => vec![bf.clone()],
    };
    Ok(RangeSpec { fell: fork && hf.is_some() && !used, base: bf, head: hf, fork: used, args })
}

/// Files that differ between `base` and `head` (`mode=fork`: only what head changed since it forked from base; `head=worktree`: the files on disk).
pub fn range(st: &State, req: &Request) -> R {
    let (idx, root) = root_of(st, req)?;
    let (_, prefix) = git_top(st, idx, root)?;
    let spec = range_spec(st, root, req.q("base").unwrap_or(""), req.q("head").unwrap_or(""), req.q("mode") == Some("fork"))?;
    let run = |mode: &str| -> Result<gitx::GitOut, ApiErr> {
        let mut args = vec!["diff", mode, "-z", "-M"];
        args.extend(DIFF_FLAGS);
        args.extend(spec.args.iter().map(|x| x.as_str()));
        args.extend(["--", "."]);
        let o = git_run(st, root, &args, 2 * 1024 * 1024)?;
        if o.code != 0 {
            return Err(gitx::err_of(&o));
        }
        Ok(o)
    };
    let (ns, nn) = (run("--name-status")?, run("--numstat")?);
    let stats = parse_numstat(&String::from_utf8_lossy(&nn.stdout));
    let all = parse_name_status(&String::from_utf8_lossy(&ns.stdout));
    let total = all.len();
    let files: Vec<Value> = all
        .into_iter()
        .filter_map(|(p, s)| {
            let rel = strip_prefix_path(&prefix, &p)?;
            if sec::blocked_rel(&rel, st.allow_secrets) {
                return None;
            }
            let (a, d) = stats.get(&p).copied().unwrap_or((None, None));
            Some(json!({ "path": rel, "status": s, "additions": a, "deletions": d }))
        })
        .take(TREE_MAX)
        .collect();
    // fork: how many commits head has that base lacks (the "n commits" of an "Only on head" list)
    let commits = match (&spec.head, spec.fork) {
        (Some(h), true) => {
            let o = git_run(st, root, &["rev-list", "--count", &format!("{}..{h}", spec.base)], 4096)?;
            String::from_utf8_lossy(&o.stdout).trim().parse::<u64>().ok()
        }
        _ => None,
    };
    ok(json!({ "base": spec.base, "head": spec.head.as_deref().unwrap_or("worktree"), "fork": spec.fork, "fell": spec.fell, "commits": commits, "files": files, "truncated": ns.truncated || total > TREE_MAX }))
}

pub fn commit(st: &State, req: &Request) -> R {
    let (idx, root) = root_of(st, req)?;
    let (_, prefix) = git_top(st, idx, root)?;
    let full = resolve_commit(st, root, req.q("hash").unwrap_or(""))?;
    let h = full.as_str();
    let o = git_run(st, root, &["show", "--no-patch", "--no-color", "--no-show-signature", "--format=%H%x1f%an%x1f%aI%x1f%B", h], 256 * 1024)?;
    if o.code != 0 {
        return Err(gitx::err_of(&o));
    }
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    let mut f = text.splitn(4, '\x1f');
    let (hash, author, date, msg) = (f.next().unwrap_or(""), f.next().unwrap_or(""), f.next().unwrap_or(""), f.next().unwrap_or("").trim_end());
    let ns = git_run(st, root, &["show", "--format=", "--name-status", "-z", "-M", "--first-parent", "-m", h, "--", "."], 2 * 1024 * 1024)?;
    let nn = git_run(st, root, &["show", "--format=", "--numstat", "-z", "-M", "--first-parent", "-m", h, "--", "."], 2 * 1024 * 1024)?;
    let files = parse_name_status(&String::from_utf8_lossy(&ns.stdout));
    let stats = parse_numstat(&String::from_utf8_lossy(&nn.stdout));
    let out: Vec<Value> = files
        .into_iter()
        .filter_map(|(p, s)| {
            let rel = strip_prefix_path(&prefix, &p)?;
            if sec::blocked_rel(&rel, st.allow_secrets) {
                return None;
            }
            let (a, d) = stats.get(&p).copied().unwrap_or((None, None));
            Some(json!({ "path": rel, "status": s, "additions": a, "deletions": d }))
        })
        .take(TREE_MAX)
        .collect();
    ok(json!({ "hash": hash, "author": author, "date": date, "message": msg, "files": out }))
}

// ---------------------------------------------------------------- compare

pub fn compare(st: &State, req: &Request) -> R {
    let (_, ra) = root_by_id(st, req.q("rootA"))?;
    let (_, rb) = root_by_id(st, req.q("rootB"))?;
    let (pa, pb) = (req.q("pathA").unwrap_or(""), req.q("pathB").unwrap_or(""));
    let (fa, a) = sec::open_file(ra, pa, st.allow_secrets)?;
    let (fb, b) = sec::open_file(rb, pb, st.allow_secrets)?;
    for f in [&fa, &fb] {
        if f.metadata().map(|m| m.len()).unwrap_or(u64::MAX) > COMPARE_MAX {
            return Err(ApiErr::new(413, "file too large to compare"));
        }
    }
    drop((fa, fb));
    let (sa, sb) = (a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned());
    let _slot = Slot::acquire(&st.git_jobs, 6).ok_or_else(busy)?;
    let mut args = vec!["diff", "--no-index"];
    args.extend(DIFF_FLAGS);
    args.extend(["-U3", "--", sa.as_str(), sb.as_str()]);
    // Run in a fresh empty scratch dir below a ceiling: git must not discover an ancestor repository
    // (its config, .gitattributes, .git/info/attributes) while comparing two arbitrary files.
    let tmp = std::env::temp_dir();
    let scratch = tmp.join(format!("nibweb-cmp-{}-{}", std::process::id(), sys::random_hex(6).map_err(|e| ApiErr::new(500, e))?));
    std::fs::create_dir(&scratch).map_err(|_| ApiErr::new(500, "cannot create scratch directory"))?;
    let res = gitx::run_in(&scratch, None, &args, Duration::from_secs(15), DIFF_CAP + 1, Some(&tmp));
    let _ = std::fs::remove_dir(&scratch);
    let o = res.map_err(|_| ApiErr::new(500, "git is not available"))?;
    if o.code > 1 {
        return Err(ApiErr::new(400, "compare failed"));
    }
    let over = o.truncated || o.stdout.len() > DIFF_CAP;
    let text = String::from_utf8_lossy(&gitx::cut_at_line(o.stdout, DIFF_CAP)).into_owned();
    let (na, nb) = (format!("{}/{}", ra.name, pa), format!("{}/{}", rb.name, pb));
    let (adds, dels, bin) = gitx::diff_stats(&text);
    let at = if text.starts_with("@@") { Some(0) } else { text.find("\n@@").map(|i| i + 1) };
    let unified = match at {
        Some(i) => format!("diff --git a/{na} b/{nb}\n--- a/{na}\n+++ b/{nb}\n{}", &text[i..]),
        None if bin => format!("Binary files a/{na} and b/{nb} differ\n"),
        None => String::new(),
    };
    let hl = crate::synhl::diff(&unified);
    ok(json!({ "unified": unified, "binary": bin, "truncated": over, "additions": adds, "deletions": dels, "hl": hl }))
}

// ---------------------------------------------------------------- search

fn globs(root: &Path, include: &str, exclude: &str) -> Result<Option<ignore::overrides::Override>, ApiErr> {
    let mut b = ignore::overrides::OverrideBuilder::new(root);
    let mut any = false;
    for (s, neg) in [(include, false), (exclude, true)] {
        for g in s.split([',', ';', '\n']).map(str::trim).filter(|g| !g.is_empty() && g.len() < 200) {
            let pat = if neg { format!("!{g}") } else { g.to_string() };
            b.add(&pat).map_err(|_| ApiErr::new(400, "invalid glob"))?;
            any = true;
        }
    }
    if !any {
        return Ok(None);
    }
    b.build().map(Some).map_err(|_| ApiErr::new(400, "invalid glob"))
}

pub fn search(st: &State, req: &Request) -> R {
    let (_, root) = root_of(st, req)?;
    let q = req.q("q").unwrap_or("");
    if q.is_empty() || q.chars().count() > 500 {
        return Err(ApiErr::new(400, "query must be 1..500 characters"));
    }
    let mut pat = if flag(req, "regex") { q.to_string() } else { regex::escape(q) };
    if flag(req, "word") {
        pat = format!(r"\b(?:{pat})\b");
    }
    let re = regex::bytes::RegexBuilder::new(&pat)
        .case_insensitive(!flag(req, "case"))
        .size_limit(8 << 20)
        .dfa_size_limit(8 << 20)
        .build()
        .map_err(|_| ApiErr::new(400, "invalid regular expression"))?;
    let ov = globs(&root.path, req.q("include").unwrap_or(""), req.q("exclude").unwrap_or(""))?;
    // A newer search from the same client supersedes this client's older one (live search aborts its fetch, but the
    // scan would run on): the older scan sees the changed id and stops; we wait briefly for its slot.
    let latest = {
        let mut m = st.search_gen.lock().unwrap_or_else(|e| e.into_inner());
        if m.len() > 256 {
            m.clear();
        }
        m.entry(req.peer.ip()).or_default().clone()
    };
    let my_id = latest.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1;
    let begun = Instant::now();
    let _slot = loop {
        if let Some(s) = Slot::acquire(&st.heavy_jobs, 2) {
            break s;
        }
        if begun.elapsed() > Duration::from_millis(500) || latest.load(std::sync::atomic::Ordering::Acquire) != my_id {
            return Err(busy());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let superseded = || latest.load(std::sync::atomic::Ordering::Acquire) != my_id;
    let mut wb = ignore::WalkBuilder::new(&root.path);
    wb.hidden(false).follow_links(false).git_global(false).require_git(false).max_filesize(Some(4 * 1024 * 1024));
    if let Some(o) = ov {
        wb.overrides(o);
    }
    let allow = st.allow_secrets;
    let root_path = root.path.clone();
    wb.filter_entry(move |e| {
        let n = e.file_name().to_string_lossy();
        if sec::is_git_name(&n) || (!allow && sec::blocked_name(&n)) {
            return false;
        }
        if let Ok(r) = e.path().strip_prefix(&root_path) {
            if sec::blocked_rel(&sec::rel_string(r), allow) {
                return false;
            }
        }
        match e.metadata() {
            Ok(m) => !sys::is_link(&m),
            Err(_) => false,
        }
    });
    let start = Instant::now();
    let mut hits: Vec<Value> = Vec::new();
    let mut files = 0usize;
    let mut truncated = false;
    'walk: for ent in wb.build().flatten() {
        if start.elapsed() > SEARCH_TIME || superseded() {
            truncated = true;
            break;
        }
        if !ent.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let Ok(f) = std::fs::File::open(ent.path()) else { continue };
        let mut data = Vec::new();
        if f.take(4 * 1024 * 1024).read_to_end(&mut data).is_err() {
            continue;
        }
        if data[..data.len().min(8192)].contains(&0) {
            continue;
        }
        files += 1;
        let rel = match ent.path().strip_prefix(&root.path) {
            Ok(r) => sec::rel_string(r),
            Err(_) => continue,
        };
        for (ln, line) in data.split(|&b| b == b'\n').enumerate() {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            // every non-empty match on the line, as [col, len] in characters (the first is also col/mlen)
            let ms: Vec<[usize; 2]> = re
                .find_iter(line)
                .filter(|m| !m.is_empty())
                .take(50)
                .map(|m| {
                    let col = String::from_utf8_lossy(&line[..m.start()]).chars().count() + 1;
                    [col, String::from_utf8_lossy(&line[m.start()..m.end()]).chars().count().min(400)]
                })
                .collect();
            if let Some(&[col, mlen]) = ms.first() {
                hits.push(json!({ "path": rel, "line": ln + 1, "col": col, "text": cut_chars(&String::from_utf8_lossy(line), 400), "mlen": mlen, "ms": ms }));
                if hits.len() >= SEARCH_MAX_HITS {
                    truncated = true;
                    break 'walk;
                }
            }
            if ln % 4096 == 4095 && (start.elapsed() > SEARCH_TIME || superseded()) {
                truncated = true;
                break 'walk;
            }
        }
    }
    ok(json!({ "hits": hits, "files": files, "truncated": truncated }))
}

// ---------------------------------------------------------------- sqlite

fn open_db(st: &State, req_root: Option<&str>, path: Option<&str>) -> Result<nib_sqlite::Db, ApiErr> {
    let (_, root) = root_by_id(st, req_root)?;
    let rel = path.unwrap_or("");
    let (f, p) = sec::open_file(root, rel, st.allow_secrets)?;
    drop(f);
    if !is_sqlite_ext(&ext_of(rel)) && !nib_sqlite::is_sqlite_file(&p) {
        return Err(ApiErr::new(415, "not a SQLite database"));
    }
    nib_sqlite::Db::open(&p).map_err(|_| ApiErr::new(400, "cannot open database"))
}

fn cell_json(c: &nib_sqlite::Cell) -> Value {
    use nib_sqlite::Cell as C;
    match c {
        C::Null => Value::Null,
        C::Int(i) => json!(i),
        C::Real(r) if r.is_finite() => json!(r),
        C::Real(r) => json!(r.to_string()),
        C::Text(s) => json!(s),
        C::Blob { len, .. } => json!({ "blob": len }),
    }
}

fn page_json(p: &nib_sqlite::Page) -> Value {
    let rows: Vec<Value> = p.rows.iter().map(|r| Value::Array(r.iter().map(cell_json).collect())).collect();
    json!({ "cols": p.cols, "rows": rows, "total": p.total, "truncated": p.truncated })
}

pub fn sqlite_tables(st: &State, req: &Request) -> R {
    let _slot = Slot::acquire(&st.heavy_jobs, 2).ok_or_else(busy)?;
    let db = open_db(st, req.q("root"), req.q("path"))?;
    let t = db.tables(false).map_err(|_| ApiErr::new(400, "cannot read schema"))?;
    let tables: Vec<Value> = t
        .iter()
        .map(|t| {
            let cols: Vec<Value> = t.columns.iter().map(|c| json!({ "name": c.name, "type": c.decl_type, "pk": c.pk })).collect();
            json!({ "name": t.name, "kind": if t.kind == nib_sqlite::TableKind::View { "view" } else { "table" }, "rows": t.rows, "columns": cols })
        })
        .collect();
    ok(json!({ "tables": tables }))
}

pub fn sqlite_page(st: &State, req: &Request) -> R {
    let _slot = Slot::acquire(&st.heavy_jobs, 2).ok_or_else(busy)?;
    let db = open_db(st, req.q("root"), req.q("path"))?;
    let table = req.q("table").ok_or_else(|| ApiErr::new(400, "missing table"))?;
    let offset = req.q("offset").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let limit = num(req, "limit", 100, 1, 1000);
    let order = req.q("order").filter(|o| !o.is_empty()).map(|o| (o, flag(req, "asc") || req.q("asc").is_none()));
    let p = db.page(table, offset, limit, order).map_err(|e| ApiErr::new(400, cut_chars(&e, 200)))?;
    ok(page_json(&p))
}

pub fn sqlite_query(st: &State, req: &Request) -> R {
    let v: Value = serde_json::from_slice(&req.body).map_err(|_| ApiErr::new(400, "invalid JSON body"))?;
    let sql = v.get("sql").and_then(|s| s.as_str()).ok_or_else(|| ApiErr::new(400, "missing sql"))?;
    if sql.len() > 20_000 {
        return Err(ApiErr::new(413, "statement too long"));
    }
    let _slot = Slot::acquire(&st.heavy_jobs, 2).ok_or_else(busy)?;
    let db = open_db(st, v.get("root").and_then(|s| s.as_str()), v.get("path").and_then(|s| s.as_str()))?;
    let cancel = AtomicBool::new(false);
    let t0 = Instant::now();
    let p = db.query(sql, Some(1000), 5000, &cancel).map_err(|e| ApiErr::new(400, cut_chars(&e, 300)))?;
    let mut o = page_json(&p);
    if let Some(m) = o.as_object_mut() {
        m.remove("total");
    }
    o["ms"] = json!(t0.elapsed().as_millis() as u64);
    ok(o)
}

// ---------------------------------------------------------------- preview/open

pub fn preview_open(st: &State, req: &Request) -> R {
    let v: Value = serde_json::from_slice(&req.body).map_err(|_| ApiErr::new(400, "invalid JSON body"))?;
    let path = v.get("path").and_then(|s| s.as_str()).unwrap_or("");
    let view = v.get("view").and_then(|s| s.as_str()).unwrap_or("file");
    if !matches!(view, "file" | "diff" | "changes") {
        return Err(ApiErr::new(400, "invalid view"));
    }
    let line = v.get("line").and_then(|l| l.as_u64()).filter(|l| *l > 0 && *l < 100_000_000);
    // locate root + relative path (path may be absolute when root is omitted)
    let (root, rel): (&Root, String) = match v.get("root").and_then(|r| r.as_str()) {
        Some(id) => {
            let (_, r) = root_by_id(st, Some(id))?;
            (r, path.to_string())
        }
        None => {
            let canon = sec::canonical(Path::new(path)).map_err(|_| ApiErr::new(404, "path not found"))?;
            let found = st.roots.iter().find_map(|r| sec::rel_of(r, &canon).map(|rel| (r, rel)));
            found.ok_or_else(|| ApiErr::new(403, "path is outside the served roots"))?
        }
    };
    let host = req.header("host").unwrap_or("");
    let mut kind = view.to_string();
    let frag = if view == "changes" {
        format!("#/changes/{}", root.id)
    } else {
        sec::rel_components(&rel)?;
        if sec::blocked_rel(&rel, st.allow_secrets) {
            return Err(ApiErr::new(403, "path is blocked by the secrets policy"));
        }
        if view == "diff" {
            format!("#/diff/{}/{}", root.id, pct_encode(&rel))
        } else {
            let p = sec::resolve(root, &rel, st.allow_secrets)?;
            if p.is_dir() {
                kind = "tree".into();
                format!("#/tree/{}/{}", root.id, pct_encode(&rel))
            } else {
                let l = line.map(|l| format!("?line={l}")).unwrap_or_default();
                format!("#/file/{}/{}{l}", root.id, pct_encode(&rel))
            }
        }
    };
    let url = format!("http://{host}/?t={}{frag}", st.token);
    if let Ok(mut r) = st.recents.lock() {
        r.retain(|x| !(x.root == root.id && x.path == rel && x.kind == kind));
        r.push_front(Recent { root: root.id.clone(), path: rel, kind, at: sys::now_secs() });
        r.truncate(20);
    }
    ok(json!({ "url": url }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_window_and_counts() {
        let data = b"a\r\nb\nccc\n\nlast";
        let (l, total) = scan_lines(std::io::Cursor::new(&data[..]), 2, 3);
        assert_eq!(total, 5);
        assert_eq!(l, vec![b"b".to_vec(), b"ccc".to_vec(), b"".to_vec()]);
        let (l, total) = scan_lines(std::io::Cursor::new(&b"x\n"[..]), 1, 10);
        assert_eq!((l.len(), total), (1, 1));
        let (l, total) = scan_lines(std::io::Cursor::new(&b""[..]), 1, 10);
        assert_eq!((l.len(), total), (0, 0));
        // an enormous single line keeps bounded memory
        let big = vec![b'x'; 200_000];
        let (l, total) = scan_lines(std::io::Cursor::new(big), 1, 1);
        assert_eq!(total, 1);
        assert_eq!(l[0].len(), LINE_KEEP_BYTES);
    }

    #[test]
    fn eol_detect() {
        assert_eq!(eol_of(b"a\r\nb\r\n"), "crlf");
        assert_eq!(eol_of(b"a\nb\n"), "lf");
        assert_eq!(eol_of(b"a\r\nb\n"), "mixed");
        assert_eq!(eol_of(b"abc"), "none");
    }

    #[test]
    fn cut() {
        assert_eq!(cut_chars("héllo", 2), "hé");
        assert_eq!(cut_chars("ab", 5), "ab");
    }

    #[test]
    fn ref_validation() {
        for good in ["HEAD", "refs/heads/main", "refs/heads/feature/x-1", "refs/remotes/origin/dev", "refs/heads/x", "refs/remotes/o/x", "a1b2c3d", &"ab12".repeat(10)] {
            assert!(ref_ok(good), "{good}");
        }
        for bad in ["", "-x", "--output=/tmp/x", "-", "a b", "a\tb", "HEAD:.env", ":/msg", "a\\b", "a\nb", "HEAD@{1}", "stash@{0}", "refs/stash", "refs/notes/x", "refs/original/refs/heads/x", "refs/heads/", "refs/heads/a..b", "refs/heads/x@{1}", "refs/heads/x^{tree}", "refs/heads/x~2", "HEAD~2", "main", "origin/dev"] {
            assert!(!ref_ok(bad), "{bad:?}");
        }
        assert!(!ref_ok(&format!("refs/heads/{}", "a".repeat(201))));
        // short names pass the character check only (resolve_ref then maps them through for-each-ref)
        assert!(name_chars_ok("feature/x-1") && name_chars_ok("origin/dev") && name_chars_ok("v1.0"));
        assert!(!name_chars_ok("stash@{0}") && !name_chars_ok("HEAD@{1}") && !name_chars_ok("a^b") && !name_chars_ok("-x"));
    }

    #[test]
    fn branches_parse() {
        let h1 = "a".repeat(40);
        let h2 = "b".repeat(40);
        let t = format!("refs/heads/main\t{h1}\nrefs/heads/feat/x\t{h2}\nrefs/remotes/origin/HEAD\t{h1}\nrefs/remotes/origin/main\t{h1}\nrefs/tags/v1\t{h1}\nbroken\nrefs/heads/bad\tnothash\n");
        let (l, r) = parse_branches(&t);
        assert_eq!(l, vec![("main".to_string(), h1.clone()), ("feat/x".to_string(), h2)]);
        assert_eq!(r, vec![("origin/main".to_string(), h1)]);
    }

    #[test]
    fn name_status_and_numstat_parse() {
        let ns = "M\0src/a.rs\0A\0new.txt\0R100\0old.txt\0renamed.txt\0D\0gone.txt\0";
        assert_eq!(
            parse_name_status(ns),
            vec![("src/a.rs".into(), "M".into()), ("new.txt".into(), "A".into()), ("renamed.txt".into(), "R".into()), ("gone.txt".into(), "D".into())]
        );
        let nn = "3\t1\tsrc/a.rs\0-\t-\tbin.dat\00\t0\t\0old.txt\0renamed.txt\0";
        let m = parse_numstat(nn);
        assert_eq!(m["src/a.rs"], (Some(3), Some(1)));
        assert_eq!(m["bin.dat"], (None, None));
        assert_eq!(m["renamed.txt"], (Some(0), Some(0)));
    }

    #[test]
    fn status_map_inherit() {
        let mut m = StatusMap::default();
        m.put("newdir", '?', true);
        m.put("src/a.rs", 'M', false);
        assert_eq!(m.lookup("newdir/x/y.txt"), Some('?'));
        assert_eq!(m.lookup("src"), Some('M'));
        assert_eq!(m.lookup("src/a.rs"), Some('M'));
        assert_eq!(m.lookup("src/clean.rs"), None);
    }
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    use std::time::Duration;

    fn t() -> Arc<Parsed> {
        Arc::new(Parsed::Tree(nib_md::parse_json("[1]")))
    }

    #[test]
    fn struct_cache_hit_invalidate_and_lru() {
        let m0 = Some(SystemTime::UNIX_EPOCH);
        let m1 = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(5));
        let mut c = StructCache::default();
        c.put("a".into(), m0, 10, t(), 100);
        assert!(c.get(Path::new("a"), m0, 10).is_some());
        assert!(c.get(Path::new("a"), m1, 10).is_none(), "mtime change invalidates");
        assert!(c.get(Path::new("a"), m0, 10).is_none(), "stale entry dropped");
        for i in 0..6 {
            c.put(format!("p{i}").into(), m0, 1, t(), 100);
        }
        assert!(c.get(Path::new("p0"), m0, 1).is_none());
        assert!(c.get(Path::new("p5"), m0, 1).is_some());
        c.put("big".into(), m0, 1, t(), SC_BUDGET + 1);
        assert!(c.get(Path::new("big"), m0, 1).is_none(), "over budget not cached");
        c.put("x".into(), m0, 1, t(), SC_BUDGET - 150);
        assert!(c.0.iter().map(|e| e.cost).sum::<usize>() <= SC_BUDGET);
    }
}
