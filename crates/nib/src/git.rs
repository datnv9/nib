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
            patch_content(diff_full(repo, &args), "No changes")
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
    if let Some((a, b, fork)) = parse_range_tag(hash) { return range_content(repo, a, b, fork, path); }
    if !crate::blame::is_hash(hash) { return Content::Notice("Invalid commit".into()); }
    patch_content(diff_full(repo, &["show", "-m", "--first-parent", "--no-color", "--no-ext-diff", "--no-textconv", "--format=", hash, "--", path]), "No changes to this file in that commit")
}

/// A branch shown in the Git tab's picker. `full` is the unambiguous ref name (`refs/heads/x`, `refs/remotes/origin/x`).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Branch { pub name: String, pub full: String, pub remote: bool }

/// One line of `git log`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Commit { pub hash: String, pub author: String, pub time: i64, pub subject: String }

pub const LOG_PAGE: usize = 100;
const LOG_FORMAT: &str = "--format=%H%x1f%an%x1f%at%x1f%s";

/// Parses `git for-each-ref --format=%(refname) refs/heads refs/remotes` (one ref per line). `refs/remotes/<r>/HEAD` is skipped.
pub fn parse_branches(out: &str) -> Vec<Branch> {
    let mut v = vec![];
    for l in out.lines() {
        let l = l.trim();
        if let Some(n) = l.strip_prefix("refs/heads/") {
            if !n.is_empty() { v.push(Branch { name: n.to_string(), full: l.to_string(), remote: false }); }
        } else if let Some(n) = l.strip_prefix("refs/remotes/") {
            if !n.is_empty() && n.contains('/') && !n.ends_with("/HEAD") { v.push(Branch { name: n.to_string(), full: l.to_string(), remote: true }); }
        }
    }
    v.sort_by(|a, b| (a.remote, &a.name).cmp(&(b.remote, &b.name)));
    v
}

/// Parses `git log -z` output made with `LOG_FORMAT`.
pub fn parse_log(out: &str) -> Vec<Commit> {
    out.split('\0').filter_map(|r| {
        let r = r.trim_start_matches('\n');
        let mut f = r.splitn(4, '\x1f');
        let (hash, author, time, subject) = (f.next()?, f.next()?, f.next()?, f.next()?);
        if !crate::blame::is_hash(hash) { return None; }
        Some(Commit { hash: hash.to_string(), author: author.to_string(), time: time.parse().unwrap_or(0), subject: subject.to_string() })
    }).collect()
}

/// Parses `git diff --name-status -z --no-renames`: `<status>\0<path>\0` pairs; `T` (type change) shows as `M`.
pub fn parse_name_status(out: &str) -> Vec<(char, String)> {
    let mut v = vec![];
    let mut it = out.split('\0');
    while let (Some(s), Some(p)) = (it.next(), it.next()) {
        let Some(c) = s.trim().chars().next() else { continue };
        if p.is_empty() { continue; }
        v.push((if c == 'T' { 'M' } else { c }, p.to_string()));
    }
    v.sort_by(|a, b| a.1.cmp(&b.1));
    v
}

/// The 7-character form of a commit hash shown in lists and labels.
pub fn short(h: &str) -> &str { h.get(..7).unwrap_or(h) }

/// A ref name is only ever passed to git after this: no empty, no leading '-', no control characters.
pub fn ref_ok(r: &str) -> bool { !r.is_empty() && !r.starts_with('-') && !r.chars().any(|c| c.is_control()) }

/// Full commit hash of `r`, or an error. Blocking.
pub fn resolve_ref(repo: &Path, r: &str) -> Result<String, String> {
    if !ref_ok(r) { return Err("Invalid ref".into()); }
    let spec = format!("{r}^{{commit}}");
    let out = git(repo, &["rev-parse", "--verify", "--quiet", "--end-of-options", &spec], None).map_err(|_| format!("Unknown ref {r}"))?;
    let h = out.trim().to_string();
    if crate::blame::is_hash(&h) { Ok(h) } else { Err(format!("Unknown ref {r}")) }
}

/// Everything the tab needs about refs: local + remote branches, the checked-out branch (None when detached or unborn), HEAD hash (None without commits).
pub struct RefInfo { pub branches: Vec<Branch>, pub current: Option<String>, pub head: Option<String> }

pub fn ref_info(repo: &Path) -> Result<RefInfo, String> {
    let out = git(repo, &["for-each-ref", "--format=%(refname)", "--", "refs/heads", "refs/remotes"], None)?;
    let current = git(repo, &["symbolic-ref", "--quiet", "--short", "HEAD"], None).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let head = resolve_ref(repo, "HEAD").ok();
    Ok(RefInfo { branches: parse_branches(&out), current, head })
}

/// One page of the log reachable from the commit `hash` (already resolved).
pub fn log_page(repo: &Path, hash: &str, skip: usize) -> Result<Vec<Commit>, String> {
    if !crate::blame::is_hash(hash) { return Err("Invalid commit".into()); }
    let (n, s) = (LOG_PAGE.to_string(), format!("--skip={skip}"));
    git(repo, &["log", "-z", "--no-color", LOG_FORMAT, "-n", &n, &s, hash, "--"], None).map(|o| parse_log(&o))
}

/// Files changed by one commit against its first parent (root commit: against nothing). Blocking.
pub fn commit_files(repo: &Path, hash: &str) -> Result<Vec<(char, String)>, String> {
    if !crate::blame::is_hash(hash) { return Err("Invalid commit".into()); }
    let out = match resolve_ref(repo, &format!("{hash}^1")) {
        Ok(p) => git(repo, &["diff", "--name-status", "-z", "--no-renames", &p, hash, "--"], None)?,
        Err(_) => git(repo, &["diff-tree", "--root", "-r", "--name-status", "-z", "--no-renames", "--no-commit-id", hash, "--"], None)?,
    };
    Ok(parse_name_status(&out))
}

/// What a compare tab or the Git tab's Compare list shows: `base` against `tip` (None = the working tree).
/// `fork`: only what `tip` changed since it forked from `base` (`base...tip`); otherwise every difference between the two (`base tip`).
fn range_args(base: &str, tip: Option<&str>, fork: bool) -> Result<Vec<String>, String> {
    if !crate::blame::is_hash(base) || tip.is_some_and(|t| !crate::blame::is_hash(t)) { return Err("Invalid commit".into()); }
    Ok(match tip {
        Some(t) if fork => vec![format!("{base}...{t}")],
        Some(t) => vec![base.to_string(), t.to_string()],
        None => vec![base.to_string()],
    })
}

/// True when the two commits share history (a `base...tip` compare needs a merge base).
pub fn has_merge_base(repo: &Path, a: &str, b: &str) -> bool {
    crate::blame::is_hash(a) && crate::blame::is_hash(b) && git(repo, &["merge-base", a, b], None).is_ok_and(|o| !o.trim().is_empty())
}

/// Commits only on `a` and only on `b` (`git rev-list --left-right --count a...b`).
pub fn ahead_behind(repo: &Path, a: &str, b: &str) -> Result<(usize, usize), String> {
    if !crate::blame::is_hash(a) || !crate::blame::is_hash(b) { return Err("Invalid commit".into()); }
    let o = git(repo, &["rev-list", "--left-right", "--count", &format!("{a}...{b}"), "--"], None)?;
    let mut it = o.split_whitespace().map(|x| x.parse::<usize>().unwrap_or(0));
    Ok((it.next().unwrap_or(0), it.next().unwrap_or(0)))
}

/// Files that differ (see `range_args`). Both are resolved hashes. Blocking.
pub fn range_files(repo: &Path, base: &str, tip: Option<&str>, fork: bool) -> Result<Vec<(char, String)>, String> {
    let r = range_args(base, tip, fork)?;
    let mut a = vec!["diff", "--name-status", "-z", "--no-renames"];
    a.extend(r.iter().map(|x| x.as_str()));
    a.push("--");
    git(repo, &a, None).map(|o| parse_name_status(&o))
}

/// Patch of one file for the read-only compare diff tab.
fn range_content(repo: &Path, base: &str, tip: Option<&str>, fork: bool, path: &str) -> Content {
    let r = match range_args(base, tip, fork) { Ok(r) => r, Err(e) => return Content::Notice(e) };
    let mut a = vec!["diff", "--no-color", "--no-ext-diff", "--no-textconv"];
    a.extend(r.iter().map(|x| x.as_str()));
    a.extend(["--", path]);
    patch_content(diff_full(repo, &a), "No differences in this file")
}

fn patch_content(r: Result<Vec<u8>, String>, empty: &str) -> Content {
    match r {
        Err(e) => Content::Notice(e),
        Ok(t) if t.iter().all(|b| b.is_ascii_whitespace()) => Content::Notice(empty.into()),
        Ok(t) if is_binary_patch(&t) => Content::Notice("binary file: no text diff available".into()),
        Ok(t) if t.len() > MAX_DIFF_BYTES => Content::Notice(format!("Diff too large to show ({} MB)", t.len() / 1_048_576)),
        Ok(t) => Content::Patch(t),
    }
}

/// Tag stored in `DiffTab::commit` for a compare diff: `a...b` (since fork), `a..b` (all differences), `a..` (against the working tree).
pub fn range_tag(base: &str, tip: Option<&str>, fork: bool) -> String {
    match tip { Some(t) if fork => format!("{base}...{t}"), Some(t) => format!("{base}..{t}"), None => format!("{base}..") }
}

/// Inverse of `range_tag`: (base, tip, fork). None for a plain commit hash.
pub fn parse_range_tag(tag: &str) -> Option<(&str, Option<&str>, bool)> {
    if let Some((a, b)) = tag.split_once("...") { return Some((a, Some(b), true)); }
    let (a, b) = tag.split_once("..")?;
    Some((a, (!b.is_empty()).then_some(b), false))
}

#[cfg(test)]
mod gv_tests {
    use super::*;
    #[test]
    fn branches_local_and_remote() {
        let b = parse_branches("refs/remotes/origin/HEAD\nrefs/remotes/origin/main\nrefs/heads/main\nrefs/heads/feat/x\nrefs/remotes/origin\n\n");
        assert_eq!(b.iter().map(|x| (x.name.as_str(), x.remote)).collect::<Vec<_>>(), vec![("feat/x", false), ("main", false), ("origin/main", true)]);
        assert_eq!(b[2].full, "refs/remotes/origin/main");
    }
    #[test]
    fn log_records() {
        let h = "a".repeat(40);
        let g = "b".repeat(40);
        let s = format!("{h}\x1fAnn\x1f1700000000\x1fFix: a\x1fb\0\n{g}\x1fBob\x1f1700000100\x1f\0");
        let v = parse_log(&s);
        assert_eq!(v.len(), 2);
        assert_eq!((v[0].author.as_str(), v[0].time, v[0].subject.as_str()), ("Ann", 1700000000, "Fix: a\x1fb"));
        assert_eq!((v[1].hash.as_str(), v[1].subject.as_str()), (g.as_str(), ""));
        assert!(parse_log("").is_empty() && parse_log("junk\x1fx\x1f1\x1fy\0").is_empty());
    }
    #[test]
    fn name_status() {
        let v = parse_name_status("M\0src/b.rs\0A\0a.txt\0T\0link\0D\0dir with space/z\0");
        assert_eq!(v, vec![('A', "a.txt".into()), ('D', "dir with space/z".into()), ('M', "link".into()), ('M', "src/b.rs".into())]);
        assert!(parse_name_status("").is_empty() && parse_name_status("M\0").is_empty());
    }
    /// Scratch repo on branch `main`; `g` runs git there and returns its trimmed output.
    fn scratch(tag: &str) -> (crate::patch::tests::Scratch, impl Fn(&[&str]) -> String) {
        let s = crate::patch::tests::Scratch::new(tag);
        let d = s.0.clone();
        let g = move |a: &[&str]| crate::patch::tests::git(&d, a).unwrap_or_else(|e| panic!("git {a:?}: {e}")).trim().to_string();
        g(&["symbolic-ref", "HEAD", "refs/heads/main"]);
        (s, g)
    }

    #[test]
    fn merge_commit_shows_first_parent_diff() {
        let (s, g) = scratch("gitmc");
        s.write("f.txt", b"one
");
        s.write("g.txt", b"g
");
        g(&["add", "."]); g(&["commit", "-q", "-m", "base"]);
        g(&["checkout", "-q", "-b", "side"]);
        s.write("f.txt", b"one
side
");
        g(&["commit", "-q", "-am", "side"]);
        g(&["checkout", "-q", "main"]);
        s.write("g.txt", b"g
main
");
        g(&["commit", "-q", "-am", "main"]);
        g(&["merge", "-q", "--no-ff", "-m", "merge", "side"]);
        let h = g(&["rev-parse", "HEAD"]);
        match commit_content(&s.0, &h, "f.txt") {
            Content::Patch(p) => assert!(String::from_utf8_lossy(&p).contains("+side"), "{}", String::from_utf8_lossy(&p)),
            Content::Notice(n) => panic!("merge shows no diff: {n}"),
            _ => panic!("unexpected"),
        }
    }

    #[test]
    fn compare_direct_fork_and_worktree() {
        let (s, g) = scratch("gvcmp");
        let d = s.0.as_path();
        s.write("a.txt", b"a
");
        g(&["add", "."]); g(&["commit", "-q", "-m", "one"]);
        let one = g(&["rev-parse", "HEAD"]);
        s.write("b.txt", b"b
");
        g(&["add", "."]); g(&["commit", "-q", "-m", "two"]);
        let two = g(&["rev-parse", "HEAD"]);
        // unrelated history: no merge base, so only the direct compare works
        g(&["checkout", "-q", "--orphan", "other"]);
        g(&["rm", "-q", "-rf", "."]);
        s.write("c.txt", b"c
");
        g(&["add", "."]); g(&["commit", "-q", "-m", "other"]);
        let other = g(&["rev-parse", "HEAD"]);
        g(&["checkout", "-q", "main"]);
        assert!(has_merge_base(d, &one, &two) && !has_merge_base(d, &two, &other));
        assert_eq!(ahead_behind(d, &one, &two).unwrap(), (0, 1));
        assert_eq!(range_files(d, &one, Some(&two), false).unwrap(), vec![('A', "b.txt".to_string())]);
        assert_eq!(range_files(d, &two, Some(&one), true).unwrap(), vec![]);
        assert_eq!(range_files(d, &two, Some(&other), false).unwrap().len(), 3);
        s.write("a.txt", b"a
edited
");
        assert_eq!(range_files(d, &one, None, false).unwrap(), vec![('M', "a.txt".to_string()), ('A', "b.txt".to_string())]);
        match commit_content(d, &range_tag(&one, None, false), "a.txt") {
            Content::Patch(p) => assert!(String::from_utf8_lossy(&p).contains("+edited")),
            _ => panic!("no worktree diff"),
        }
    }

    #[test]
    fn refs_validated() {
        assert!(ref_ok("main") && ref_ok("refs/heads/a-b") && ref_ok("origin/x"));
        assert!(!ref_ok("") && !ref_ok("-x") && !ref_ok("--output=/tmp/x") && !ref_ok("a\nb"));
        assert_eq!(range_tag("aaaaaaa", Some("bbbbbbb"), true), "aaaaaaa...bbbbbbb");
        for (b, f) in [(Some("bbbbbbb"), true), (Some("bbbbbbb"), false), (None, false)] {
            assert_eq!(parse_range_tag(&range_tag("aaaaaaa", b, f)), Some(("aaaaaaa", b, f)));
        }
        assert_eq!(parse_range_tag("aaaaaaa"), None);
    }
}

pub fn run(repo: &Path, args: &[&str]) -> Result<(), String> { git(repo, args, None).map(|_| ()) }
