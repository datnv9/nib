//! Git through the CLI only. Args are never built through a shell; every call is hardened so that
//! repository config cannot make git run programs (fsmonitor, external diff, textconv, pager, hooks).
use crate::sec::{blocked_rel, ApiErr};
use crate::sys;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub struct GitOut {
    pub stdout: Vec<u8>,
    pub code: i32,
    pub truncated: bool,
    pub stderr: String,
}

pub const DIFF_CAP: usize = 2 * 1024 * 1024;

/// Hardened git invocation. `trust` = Some(dir) adds safe.directory for that dir (the --trust-git
/// switch); without it git applies its own ownership check ("dubious ownership") on the repository.
///
/// Before the real command, every `filter.<name>.*` driver visible in system/global/local/included
/// config is neutralised (clean/smudge/process emptied, required=false): status/diff would otherwise
/// run them to normalise worktree files, which is arbitrary code execution from repository config.
pub fn run(cwd: &Path, trust: Option<&Path>, args: &[&str], timeout: Duration, cap: usize) -> Result<GitOut, String> {
    run_in(cwd, trust, args, timeout, cap, None)
}

/// Like [`run`]; `ceiling` sets GIT_CEILING_DIRECTORIES so git never walks above it to find a repository
/// (used for `diff --no-index` in an empty scratch directory so ancestor repos/attributes are not picked up).
pub fn run_in(cwd: &Path, trust: Option<&Path>, args: &[&str], timeout: Duration, cap: usize, ceiling: Option<&Path>) -> Result<GitOut, String> {
    let overrides = filter_overrides(cwd, trust, ceiling)?;
    spawn_git(cwd, trust, &overrides, ceiling, args, timeout, cap, None)
}

/// Like [`run`] with `input` written to git's stdin (write mode: `git apply -` gets a patch rebuilt server-side).
pub fn run_with_input(cwd: &Path, trust: Option<&Path>, args: &[&str], input: &[u8], timeout: Duration, cap: usize) -> Result<GitOut, String> {
    let overrides = filter_overrides(cwd, trust, None)?;
    spawn_git(cwd, trust, &overrides, None, args, timeout, cap, Some(input))
}

/// Non-empty records of NUL-separated git output (`-z`).
pub fn nul_records(b: &[u8]) -> impl Iterator<Item = &[u8]> {
    b.split(|&x| x == 0).filter(|r| !r.is_empty())
}

/// The null device as git spells it (used to switch hooks / attributes off).
pub const NULL_FILE: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

/// `-c` assignments disabling every configured filter driver. Fails closed when the config cannot be
/// read or a driver name cannot be expressed on a command line.
fn filter_overrides(cwd: &Path, trust: Option<&Path>, ceiling: Option<&Path>) -> Result<Vec<String>, String> {
    let o = spawn_git(cwd, trust, &[], ceiling, &["config", "-z", "--get-regexp", r"^filter\."], Duration::from_secs(10), 1024 * 1024, None)?;
    if o.code == 1 {
        return Ok(vec![]); // no matching keys
    }
    if o.code != 0 {
        return Err("cannot read git configuration".into());
    }
    let mut names: Vec<String> = Vec::new();
    for rec in nul_records(&o.stdout) {
        let key = rec.split(|&b| b == b'\n').next().unwrap_or(rec);
        let key = String::from_utf8_lossy(key);
        let Some(rest) = key.strip_prefix("filter.") else { continue };
        let Some((name, _var)) = rest.rsplit_once('.') else { continue };
        if name.is_empty() || name.contains('=') || name.contains('\n') {
            return Err("unsupported filter driver name in git configuration".into());
        }
        if !names.iter().any(|n| n == name) {
            names.push(name.to_string());
        }
    }
    let mut out = Vec::new();
    for n in names {
        for var in ["clean", "smudge", "process"] {
            out.push(format!("filter.{n}.{var}="));
        }
        out.push(format!("filter.{n}.required=false"));
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn spawn_git(cwd: &Path, trust: Option<&Path>, overrides: &[String], ceiling: Option<&Path>, args: &[&str], timeout: Duration, cap: usize, input: Option<&[u8]>) -> Result<GitOut, String> {
    let mut cmd = Command::new(crate::gitbin::path());
    cmd.arg("--no-pager").arg("--no-optional-locks").arg("--literal-pathspecs");
    let null_file = if cfg!(windows) { "NUL" } else { "/dev/null" };
    for c in [
        "core.fsmonitor=false",
        "core.quotepath=off",
        "core.pager=cat",
        "diff.external=",
        "log.showSignature=false",
        "core.sshCommand=false",
        "credential.helper=",
        "protocol.ext.allow=never",
        "submodule.recurse=false",
        "diff.ignoreSubmodules=all",
        "status.submoduleSummary=false",
        "diff.submodule=short",
    ] {
        cmd.arg("-c").arg(c);
    }
    cmd.arg("-c").arg(format!("core.attributesFile={null_file}"));
    for c in overrides {
        cmd.arg("-c").arg(c);
    }
    if let Some(t) = trust {
        cmd.arg("-c").arg(format!("safe.directory={}", t.to_string_lossy().replace('\\', "/")));
    }
    cmd.args(args);
    cmd.current_dir(cwd);
    cmd.env("GIT_TERMINAL_PROMPT", "0").env("GIT_OPTIONAL_LOCKS", "0").env("GIT_PAGER", "cat").env("GIT_ASKPASS", "").env("GIT_CONFIG_NOSYSTEM", "0").env("GIT_ATTR_NOSYSTEM", "1");
    for v in ["GIT_EXTERNAL_DIFF", "GIT_DIFF_OPTS", "GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_SSH", "GIT_SSH_COMMAND", "GIT_CEILING_DIRECTORIES", "GIT_CONFIG_PARAMETERS", "GIT_CONFIG_COUNT", "NIB_WEB_TOKEN"] {
        cmd.env_remove(v);
    }
    if let Some(c) = ceiling {
        cmd.env("GIT_CEILING_DIRECTORIES", c);
    }
    cmd.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    sys::no_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("cannot run git: {e}"))?;
    if let (Some(inp), Some(mut si)) = (input, child.stdin.take()) {
        let inp = inp.to_vec();
        std::thread::spawn(move || {
            use std::io::Write;
            let _ = si.write_all(&inp);
        });
    }
    let over = Arc::new(AtomicBool::new(false));
    let mut so = child.stdout.take().ok_or("no stdout")?;
    let mut se = child.stderr.take().ok_or("no stderr")?;
    let over2 = over.clone();
    let t_out = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 65536];
        loop {
            match so.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let room = cap.saturating_sub(buf.len());
                    buf.extend_from_slice(&chunk[..n.min(room)]);
                    if n > room {
                        over2.store(true, Ordering::Relaxed);
                        break;
                    }
                }
            }
        }
        buf
    });
    let t_err = std::thread::spawn(move || {
        let mut b = vec![0u8; 4096];
        let mut n = 0;
        while n < b.len() {
            match se.read(&mut b[n..]) {
                Ok(0) | Err(_) => break,
                Ok(k) => n += k,
            }
        }
        let _ = std::io::copy(&mut se, &mut std::io::sink());
        b.truncate(n);
        String::from_utf8_lossy(&b).into_owned()
    });
    let start = Instant::now();
    let mut timed_out = false;
    let mut nap = Duration::from_micros(250);
    let code = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s.code().unwrap_or(-1),
            Ok(None) => {}
            Err(e) => return Err(e.to_string()),
        }
        if over.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            break 0;
        }
        if start.elapsed() > timeout {
            timed_out = true;
            let _ = child.kill();
            let _ = child.wait();
            break -1;
        }
        std::thread::sleep(nap);
        nap = (nap * 2).min(Duration::from_millis(5));
    };
    let stdout = t_out.join().unwrap_or_default();
    let stderr = t_err.join().unwrap_or_default();
    if timed_out {
        return Err("git timed out".into());
    }
    Ok(GitOut { stdout, code, truncated: over.load(Ordering::Relaxed), stderr })
}

/// Map a failed git call to an API error with a stable, safe message.
pub fn err_of(o: &GitOut) -> ApiErr {
    let s = o.stderr.to_ascii_lowercase();
    if s.contains("dubious ownership") || s.contains("safe.directory") {
        ApiErr::new(403, "git repository is owned by another user; restart the server with --trust-git to allow it")
    } else if s.contains("not a git repository") {
        ApiErr::new(400, "not a git repository")
    } else if s.contains("unknown revision") || s.contains("bad object") || s.contains("bad revision") || s.contains("not a valid object") {
        ApiErr::new(404, "unknown revision")
    } else {
        ApiErr::new(400, "git command failed")
    }
}

pub fn valid_hash(h: &str) -> bool {
    (4..=64).contains(&h.len()) && h.bytes().all(|b| b.is_ascii_hexdigit())
}

#[derive(Debug, Default, PartialEq)]
pub struct Status {
    pub branch: String,
    pub ahead: u32,
    pub behind: u32,
    pub staged: Vec<(String, char, Option<String>)>,
    pub unstaged: Vec<(String, char, Option<String>)>,
    pub untracked: Vec<String>,
    pub conflicted: Vec<String>,
    pub ignored: Vec<String>,
}

/// Parse `git status --porcelain=v2 --branch -z`.
pub fn parse_status(out: &[u8]) -> Status {
    let mut st = Status::default();
    let text = String::from_utf8_lossy(out);
    let mut it = text.split('\0');
    while let Some(rec) = it.next() {
        if rec.is_empty() {
            continue;
        }
        if let Some(h) = rec.strip_prefix("# ") {
            if let Some(b) = h.strip_prefix("branch.head ") {
                st.branch = b.to_string();
            } else if let Some(ab) = h.strip_prefix("branch.ab ") {
                for p in ab.split(' ') {
                    if let Some(n) = p.strip_prefix('+') {
                        st.ahead = n.parse().unwrap_or(0);
                    } else if let Some(n) = p.strip_prefix('-') {
                        st.behind = n.parse().unwrap_or(0);
                    }
                }
            }
            continue;
        }
        let kind = rec.as_bytes()[0];
        match kind {
            b'1' | b'2' => {
                let nf = if kind == b'1' { 9 } else { 10 };
                let parts: Vec<&str> = rec.splitn(nf, ' ').collect();
                if parts.len() < nf {
                    continue;
                }
                let xy: Vec<char> = parts[1].chars().collect();
                let path = parts[nf - 1].to_string();
                let old = if kind == b'2' { it.next().map(|s| s.to_string()) } else { None };
                if xy.len() == 2 {
                    if xy[0] != '.' {
                        st.staged.push((path.clone(), xy[0], old.clone()));
                    }
                    if xy[1] != '.' {
                        st.unstaged.push((path, xy[1], old));
                    }
                }
            }
            b'u' => {
                let parts: Vec<&str> = rec.splitn(11, ' ').collect();
                if parts.len() == 11 {
                    st.conflicted.push(parts[10].to_string());
                }
            }
            b'?' => st.untracked.push(rec[2..].to_string()),
            b'!' => st.ignored.push(rec[2..].to_string()),
            _ => {}
        }
    }
    st
}

/// Parse one C-quoted token (`"..."`, git's quoting of unusual path names) at the start of `s`.
/// Returns the unquoted text (octal escapes become bytes) and the remainder after the closing quote.
fn take_quoted(s: &str) -> Option<(String, &str)> {
    let b = s.as_bytes();
    if b.first() != Some(&b'"') {
        return None;
    }
    let mut out: Vec<u8> = Vec::new();
    let mut i = 1;
    while i < b.len() {
        match b[i] {
            b'"' => return Some((String::from_utf8_lossy(&out).into_owned(), &s[i + 1..])),
            b'\\' => {
                i += 1;
                let c = *b.get(i)?;
                match c {
                    b'a' => out.push(7),
                    b'b' => out.push(8),
                    b'f' => out.push(12),
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'v' => out.push(11),
                    b'0'..=b'3' => {
                        let mut v = (c - b'0') as u32;
                        let mut n = 1;
                        while n < 3 && matches!(b.get(i + 1), Some(b'0'..=b'7')) {
                            i += 1;
                            v = v * 8 + (b[i] - b'0') as u32;
                            n += 1;
                        }
                        out.push(v as u8);
                    }
                    other => out.push(other),
                }
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    None // unterminated
}

/// A path token from a `---`/`+++`/`rename`/`copy` line: quoted or plain (plain may be followed by a tab).
fn path_token(s: &str) -> String {
    let s = s.trim_end_matches(['\r', '\n']);
    match take_quoted(s) {
        Some((p, _)) => p,
        None => s.split('\t').next().unwrap_or("").to_string(),
    }
}

/// Every plausible (a-path, b-path) reading of a `diff --git` header remainder. Names with spaces make
/// the plain form ambiguous, so all split points are returned (the caller blocks if any of them is blocked).
fn header_paths(rest: &str) -> Vec<String> {
    let rest = rest.trim_end_matches(['\r', '\n']);
    let mut v = Vec::new();
    let second = |r: &str| take_quoted(r).map(|(q, _)| q).unwrap_or_else(|| r.to_string());
    if let Some((first, after)) = take_quoted(rest) {
        v.push(first);
        v.push(second(after.strip_prefix(' ').unwrap_or(after)));
    } else {
        for (i, _) in rest.match_indices(' ') {
            v.push(rest[..i].to_string());
            v.push(second(&rest[i + 1..]));
        }
        v.push(rest.to_string());
    }
    v
}

fn section_blocked(lines: &[&str], allow_secrets: bool) -> bool {
    let mut cands: Vec<String> = Vec::new();
    for (n, line) in lines.iter().enumerate() {
        if n == 0 {
            if let Some(r) = line.strip_prefix("diff --git ") {
                cands.extend(header_paths(r));
            } else if let Some(r) = line.strip_prefix("diff --cc ").or_else(|| line.strip_prefix("diff --combined ")) {
                cands.push(path_token(r));
            }
            continue;
        }
        if line.starts_with("@@") {
            break; // hunk content can never be mistaken for a header line
        }
        for p in ["rename from ", "rename to ", "copy from ", "copy to ", "--- ", "+++ "] {
            if let Some(r) = line.strip_prefix(p) {
                cands.push(path_token(r));
            }
        }
    }
    cands.iter().any(|c| blocked_rel(c, allow_secrets))
}

/// Drop whole-file sections of a unified diff whose path (header, rename/copy and ---/+++ lines, with
/// C-quoted names unquoted) is on the blocklist / .git.
pub fn filter_diff(text: &str, allow_secrets: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut sec: Vec<&str> = Vec::new();
    let flush = |sec: &mut Vec<&str>, out: &mut String| {
        if !sec.is_empty() && !section_blocked(sec, allow_secrets) {
            for l in sec.iter() {
                out.push_str(l);
            }
        }
        sec.clear();
    };
    for line in text.split_inclusive('\n') {
        if line.starts_with("diff --git ") || line.starts_with("diff --cc ") || line.starts_with("diff --combined ") {
            flush(&mut sec, &mut out);
        }
        sec.push(line);
    }
    flush(&mut sec, &mut out);
    out
}

/// (additions, deletions, binary) of a unified diff.
pub fn diff_stats(text: &str) -> (u64, u64, bool) {
    let (mut a, mut d) = (0u64, 0u64);
    let mut in_hunk = false;
    let mut binary = false;
    for line in text.lines() {
        if line.starts_with("diff --git ") || line.starts_with("diff --cc ") {
            in_hunk = false;
        } else if line.starts_with("@@") {
            in_hunk = true;
        } else if in_hunk {
            match line.as_bytes().first() {
                Some(b'+') => a += 1,
                Some(b'-') => d += 1,
                _ => {}
            }
        } else if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
            binary = true;
        }
    }
    (a, d, binary && a == 0 && d == 0)
}

pub fn cut_at_line(mut v: Vec<u8>, cap: usize) -> Vec<u8> {
    if v.len() > cap {
        v.truncate(cap);
        if let Some(i) = v.iter().rposition(|&b| b == b'\n') {
            v.truncate(i + 1);
        }
    }
    v
}

// ---------------------------------------------------------------- write mode helpers

/// 64-bit FNV-1a of `bytes` plus the length, as hex. A staleness check ("did this change since you looked"),
/// not a security primitive.
pub fn fnv_hex(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}-{:x}", bytes.len())
}

/// One file of a unified diff: everything before the first hunk, and each hunk's full text.
#[derive(Debug, Default, PartialEq)]
pub struct FileDiff {
    pub header: String,
    pub hunks: Vec<String>,
}

/// Split a unified diff into files and hunks (a hunk runs from its `@@` line up to the next `@@` /
/// `diff --git` line, so `\ No newline at end of file` stays with its hunk).
pub fn split_diff(text: &str) -> Vec<FileDiff> {
    let mut files: Vec<FileDiff> = Vec::new();
    let mut in_hunk = false;
    for line in text.split_inclusive('\n') {
        if line.starts_with("diff --git ") || line.starts_with("diff --cc ") || line.starts_with("diff --combined ") {
            files.push(FileDiff::default());
            in_hunk = false;
        }
        let Some(f) = files.last_mut() else { continue };
        if line.starts_with("@@") {
            f.hunks.push(String::new());
            in_hunk = true;
        }
        if in_hunk {
            if let Some(h) = f.hunks.last_mut() {
                h.push_str(line);
            }
        } else {
            f.header.push_str(line);
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_and_hash() {
        let d = "diff --git a/x b/x\nindex 1..2 100644\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n@@ -9 +9 @@\n-c\n+d\n\\ No newline at end of file\ndiff --git a/y b/y\n--- a/y\n+++ b/y\n@@ -1 +1 @@\n-q\n+r\n";
        let f = split_diff(d);
        assert_eq!(f.len(), 2);
        assert_eq!(f[0].hunks.len(), 2);
        assert!(f[0].header.starts_with("diff --git a/x b/x") && f[0].header.ends_with("+++ b/x\n"));
        assert!(f[0].hunks[1].ends_with("No newline at end of file\n"));
        assert_eq!(f[1].hunks.len(), 1);
        assert_ne!(fnv_hex(b"a"), fnv_hex(b"b"));
        assert_eq!(fnv_hex(b"a"), fnv_hex(b"a"));
    }

    #[test]
    fn status_parse() {
        let raw = b"# branch.oid abc\0# branch.head main\0# branch.upstream o/main\0# branch.ab +2 -1\0\
1 M. N... 100644 100644 100644 a b src/a.rs\0\
1 .M N... 100644 100644 100644 a b src/b b.rs\0\
2 R. N... 100644 100644 100644 a b R100 new.rs\0old.rs\0\
u UU N... 100644 100644 100644 100644 a b c conflict.txt\0\
? untracked.txt\0";
        let s = parse_status(raw);
        assert_eq!(s.branch, "main");
        assert_eq!((s.ahead, s.behind), (2, 1));
        assert_eq!(s.staged.len(), 2);
        assert_eq!(s.staged[1], ("new.rs".into(), 'R', Some("old.rs".into())));
        assert_eq!(s.unstaged, vec![("src/b b.rs".to_string(), 'M', None)]);
        assert_eq!(s.conflicted, vec!["conflict.txt"]);
        assert_eq!(s.untracked, vec!["untracked.txt"]);
    }

    #[test]
    fn diff_filter_and_stats() {
        let d = "diff --git a/ok.txt b/ok.txt\n--- a/ok.txt\n+++ b/ok.txt\n@@ -1 +1 @@\n-a\n+b\ndiff --git a/.env b/.env\n--- a/.env\n+++ b/.env\n@@ -1 +1 @@\n-S=1\n+S=2\ndiff --git a/dir/x.pem b/dir/x.pem\n@@ -1 +1 @@\n-k\n+l\n";
        let f = filter_diff(d, false);
        assert!(f.contains("ok.txt") && !f.contains(".env") && !f.contains("x.pem"));
        assert!(filter_diff(d, true).contains(".env"));
        assert_eq!(diff_stats(&f), (1, 1, false));
        assert_eq!(diff_stats("diff --git a/x b/x\nBinary files a/x and b/x differ\n"), (0, 0, true));
        assert_eq!(diff_stats("diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n--- c\n+++ d\n"), (1, 1, false));
    }

    #[test]
    fn diff_filter_quoted_and_renamed_names() {
        let hunk = "@@ -1 +1 @@\n-a\n+b\n";
        let mk = |h: &str, extra: &str| format!("diff --git {h}\n{extra}{hunk}");
        let ok = mk("a/ok.txt b/ok.txt", "");
        for (name, d) in [
            ("quoted quote", mk(r#""a/we\"ird.pem" "b/we\"ird.pem""#, "")),
            ("quoted tab", mk(r#""a/t\tab/.env" "b/t\tab/.env""#, "")),
            ("octal escapes", mk(r#""a/caf\303\251/id_rsa" "b/caf\303\251/id_rsa""#, "")),
            ("quoted a, plain b", mk(r#""a/x\"y.txt" b/dir/key.pem"#, "")),
            ("plain a, quoted b", mk(r#"a/ok.txt "b/new\"name.key""#, "")),
            ("rename to secret", mk("a/old.txt b/new.txt", "similarity index 90%\nrename from old.txt\nrename to prod.pem\n")),
            ("rename from secret", mk("a/x.txt b/y.txt", "rename from .aws/credentials\nrename to y.txt\n")),
            ("copy quoted", mk("a/x.txt b/y.txt", "copy from x.txt\ncopy to \"d\\\"/.env\"\n")),
            ("spaces", mk("a/my dir/server.pem b/my dir/server.pem", "")),
            ("git internals", mk("a/.git/config b/.git/config", "")),
            ("plus/minus lines", mk("a/x.txt b/y.txt", "--- a/x.txt\n+++ b/secrets/.env\n")),
        ] {
            let both = format!("{ok}{d}{ok}");
            let f = filter_diff(&both, false);
            assert_eq!(f.matches("diff --git").count(), 2, "{name}: {f}");
            assert!(!f.contains("pem") && !f.contains(".env") && !f.contains("id_rsa") && !f.contains(".key") && !f.contains(".git/") && !f.contains("credentials"), "{name}: {f}");
        }
        // a hunk line that looks like a header must not drop or confuse anything
        let tricky = "diff --git a/ok.txt b/ok.txt\n@@ -1 +1 @@\n--- a/x.pem\n+++ b/x.pem\n";
        assert_eq!(filter_diff(tricky, false), tricky);
        // allow-secrets keeps secrets but never .git
        let s = mk(r#""a/we\"ird.pem" "b/we\"ird.pem""#, "");
        assert_eq!(filter_diff(&s, true), s);
        assert!(filter_diff(&mk("a/.git/config b/.git/config", ""), true).is_empty());
        assert_eq!(take_quoted(r#""a\\b\"c" rest"#), Some((r#"a\b"c"#.to_string(), " rest")));
        assert_eq!(take_quoted(r#""caf\303\251""#).unwrap().0, "caf\u{e9}");
        assert!(take_quoted(r#""unterminated"#).is_none());
    }

    #[test]
    fn hashes() {
        assert!(valid_hash("abcdef0"));
        assert!(!valid_hash("abc"));
        assert!(!valid_hash("--output=x"));
        assert!(!valid_hash("HEAD"));
    }
}
