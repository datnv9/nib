//! Git CLI helpers: repo detection, `status --porcelain=v2`, per-file diff sources.
use std::path::{Path, PathBuf};

use crate::patch::{git, git_bytes};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind { Staged, Unstaged, Untracked, Conflict }

impl Kind {
    pub fn order(self) -> u8 { match self { Kind::Staged => 0, Kind::Unstaged => 1, Kind::Untracked => 2, Kind::Conflict => 3 } }
    pub fn title(self) -> &'static str { match self { Kind::Staged => "Staged changes", Kind::Unstaged => "Unstaged changes", Kind::Untracked => "Untracked", Kind::Conflict => "Conflicts" } }
}

#[derive(Clone, Debug)]
pub struct Change { pub path: String, pub kind: Kind, pub code: char }

/// What a diff tab shows. Patches stay raw bytes (CRLF / Latin-1 safe).
#[derive(Clone, PartialEq, Debug)]
pub enum Content { Patch(Vec<u8>), Conflict(String), Notice(String) }

/// Nearest ancestor containing `.git` (no process is started; git only runs after the folder is trusted).
pub fn find_repo_root(dir: &Path) -> Option<PathBuf> {
    dir.ancestors().find(|d| d.join(".git").exists()).map(|d| d.to_path_buf())
}

pub fn status(repo: &Path) -> Result<Vec<Change>, String> {
    let out = git(repo, &["status", "--porcelain=v2", "-z", "--untracked-files=all", "--no-renames"], None)?;
    let mut v = vec![];
    for t in out.split('\0') {
        let b = t.as_bytes();
        if b.len() < 4 { continue; }
        match b[0] {
            b'1' => {
                let f: Vec<&str> = t.splitn(9, ' ').collect();
                if f.len() < 9 { continue; }
                let xy = f[1].as_bytes();
                let norm = |c: u8| if c == b'T' { 'M' } else { c as char };
                if xy[0] != b'.' { v.push(Change { path: f[8].to_string(), kind: Kind::Staged, code: norm(xy[0]) }); }
                if xy[1] != b'.' { v.push(Change { path: f[8].to_string(), kind: Kind::Unstaged, code: norm(xy[1]) }); }
            }
            b'u' => {
                let f: Vec<&str> = t.splitn(11, ' ').collect();
                if f.len() == 11 { v.push(Change { path: f[10].to_string(), kind: Kind::Conflict, code: '!' }); }
            }
            b'?' => v.push(Change { path: t[2..].to_string(), kind: Kind::Untracked, code: 'U' }),
            _ => {}
        }
    }
    v.sort_by(|a, b| (a.kind.order(), &a.path).cmp(&(b.kind.order(), &b.path)));
    Ok(v)
}

/// VS Code style status colours (0xRRGGBB).
pub fn color(code: char, dark: bool) -> u32 {
    match (code, dark) {
        ('M', true) => 0xe2c08d, ('M', false) => 0x895503,
        ('A', true) => 0x81b88b, ('A', false) => 0x587c0c,
        ('D', true) => 0xc74e39, ('D', false) => 0xad0707,
        ('U', true) => 0x73c991, ('U', false) => 0x007100,
        ('!', true) => 0xe4676b, ('!', false) => 0xad0707,
        (_, true) => 0x73c991, (_, false) => 0x007100,
    }
}

pub(crate) const MAX_DIFF_BYTES: usize = 2 * 1024 * 1024;

/// Diffs are read with the whole file as context, so the diff view can show the full file or expand any gap.
/// A file under MAX_DIFF_BYTES has fewer lines than this, so every line fits; bigger output falls back to 3 lines.
pub(crate) const FULL_CTX: &str = "-U2097152";

/// `git <args with {ctx}>` with full context, else with git's default context when that output is too large.
fn diff_full(repo: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let with = |ctx: &'static str| -> Vec<&str> { let mut a = args.to_vec(); let i = a.iter().position(|x| *x == "--").unwrap_or(a.len()); a.insert(i, ctx); a };
    let t = git_bytes(repo, &with(FULL_CTX), None)?;
    if t.len() <= MAX_DIFF_BYTES { return Ok(t); }
    git_bytes(repo, &with("-U3"), None)
}

pub(crate) fn is_binary_patch(t: &[u8]) -> bool {
    t.split(|&b| b == b'\n').any(|l| l.starts_with(b"Binary files ") || l.starts_with(b"GIT binary patch"))
}

/// Blocking; call from a background task.
pub fn content(repo: &Path, path: &str, kind: Kind) -> Content {
    match kind {
        Kind::Untracked => untracked_patch(repo, path),
        Kind::Conflict => match std::fs::read(repo.join(path)) { Ok(t) => Content::Conflict(String::from_utf8_lossy(&t).into_owned()), Err(e) => Content::Notice(format!("Cannot read file: {e}")) },
        Kind::Staged | Kind::Unstaged => {
            let mut args = vec!["diff", "--no-color"];
            if kind == Kind::Staged { args.push("--cached"); }
            args.extend(["--", path]);
            match diff_full(repo, &args) {
                Err(e) => Content::Notice(e),
                Ok(t) if t.iter().all(|b| b.is_ascii_whitespace()) => Content::Notice("No changes".into()),
                Ok(t) if is_binary_patch(&t) => Content::Notice("binary file: no text diff available".into()),
                Ok(t) if t.len() > MAX_DIFF_BYTES => Content::Notice(format!("Diff too large to show ({} MB)", t.len() / 1_048_576)),
                Ok(t) => Content::Patch(t),
            }
        }
    }
}

/// An untracked file shown as one all-added hunk. Size is checked from metadata before reading.
fn untracked_patch(repo: &Path, path: &str) -> Content {
    let full = repo.join(path);
    match std::fs::metadata(&full) {
        Ok(m) if m.len() as usize > MAX_DIFF_BYTES => return Content::Notice(format!("File too large to diff ({} MB)", m.len() / 1_048_576)),
        Ok(m) if !m.is_file() => return Content::Notice("Not a regular file".into()),
        Err(e) => return Content::Notice(format!("Cannot read file: {e}")),
        _ => {}
    }
    let bytes = match std::fs::read(&full) { Ok(b) => b, Err(e) => return Content::Notice(format!("Cannot read file: {e}")) };
    if bytes.iter().take(8000).any(|&b| b == 0) { return Content::Notice("binary file: no text diff available".into()); }
    let mut out = format!("diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n").into_bytes();
    if bytes.is_empty() { return Content::Patch(out); }
    let lines: Vec<&[u8]> = bytes.split_inclusive(|&b| b == b'\n').collect();
    out.extend_from_slice(format!("@@ -0,0 +1,{} @@\n", lines.len()).as_bytes());
    for l in &lines {
        out.push(b'+');
        out.extend_from_slice(l.strip_suffix(b"\n").unwrap_or(l));
        out.push(b'\n');
    }
    if !bytes.ends_with(b"\n") { out.extend_from_slice(b"\\ No newline at end of file\n"); }
    Content::Patch(out)
}

/// Patch of one file in one commit (`git show <hash> -- <file>`), for the read-only commit diff tab.
pub fn commit_content(repo: &Path, hash: &str, path: &str) -> Content {
    if !crate::blame::is_hash(hash) { return Content::Notice("Invalid commit".into()); }
    match diff_full(repo, &["show", "--no-color", "--no-ext-diff", "--no-textconv", "--format=", hash, "--", path]) {
        Err(e) => Content::Notice(e),
        Ok(t) if t.iter().all(|b| b.is_ascii_whitespace()) => Content::Notice("No changes to this file in that commit".into()),
        Ok(t) if is_binary_patch(&t) => Content::Notice("binary file: no text diff available".into()),
        Ok(t) if t.len() > MAX_DIFF_BYTES => Content::Notice(format!("Diff too large to show ({} MB)", t.len() / 1_048_576)),
        Ok(t) => Content::Patch(t),
    }
}

pub fn run(repo: &Path, args: &[&str]) -> Result<(), String> { git(repo, args, None).map(|_| ()) }
