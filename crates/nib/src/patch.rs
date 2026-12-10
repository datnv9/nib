//! Partial unified-patch builder: stage / unstage / restore selected lines.
use std::{io::Write, path::Path, process::{Command, Stdio}, time::Duration};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side { Old, New }

/// A selection of lines: start on one side, end on possibly another (patch order between).
#[derive(Clone, Copy, Debug)]
pub struct Sel { pub side: Side, pub start: usize, pub end_side: Side, pub end: usize }

/// Forward = apply the diff as is (stage). Reverse = apply the diff reversed (unstage/restore).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dir { Forward, Reverse }

#[derive(Clone, Debug)]
pub struct Hunk { pub old_start: usize, pub new_start: usize, pub tail: Vec<u8>, pub lines: Vec<Vec<u8>> }
#[derive(Clone, Debug, Default)]
pub struct FilePatch { pub path: String, pub header: Vec<Vec<u8>>, pub hunks: Vec<Hunk> }

fn find(h: &[u8], n: &[u8]) -> Option<usize> { h.windows(n.len()).position(|w| w == n) }
fn rfind(h: &[u8], n: &[u8]) -> Option<usize> { h.windows(n.len()).rposition(|w| w == n) }
fn num(s: &[u8]) -> usize { std::str::from_utf8(s).ok().and_then(|s| s.parse().ok()).unwrap_or(1) }

/// Splits a unified diff into files. Works on raw bytes and splits on `\n` only, so CR and non-UTF-8 bytes survive.
pub fn split_files(patch: &[u8]) -> Vec<FilePatch> {
    let mut out: Vec<FilePatch> = vec![];
    let mut lines: Vec<&[u8]> = patch.split(|&b| b == b'\n').collect();
    if lines.last().is_some_and(|l| l.is_empty()) { lines.pop(); }
    for line in lines {
        if line.starts_with(b"diff --git ") {
            let path = rfind(line, b" b/").map(|i| String::from_utf8_lossy(&line[i + 3..]).into_owned()).unwrap_or_default();
            out.push(FilePatch { path, header: vec![line.to_vec()], hunks: vec![] });
        } else if let Some(f) = out.last_mut() {
            if let Some(rest) = line.strip_prefix(b"@@ -") {
                let (a, b) = match find(rest, b" +") { Some(i) => (&rest[..i], &rest[i + 2..]), None => (&b"1"[..], &b"1 @@"[..]) };
                let old_start = num(a.split(|&c| c == b',').next().unwrap_or(b"1"));
                let (b, tail) = match find(b, b" @@") { Some(i) => (&b[..i], &b[i + 3..]), None => (b, &b""[..]) };
                let new_start = num(b.split(|&c| c == b',').next().unwrap_or(b"1"));
                f.hunks.push(Hunk { old_start, new_start, tail: tail.to_vec(), lines: vec![] });
            } else if let Some(h) = f.hunks.last_mut() {
                h.lines.push(line.to_vec());
            } else {
                f.header.push(line.to_vec());
            }
        }
    }
    out
}

fn numbers(f: &FilePatch) -> Vec<Vec<(Option<usize>, Option<usize>)>> {
    f.hunks.iter().map(|h| {
        let (mut o, mut n) = (h.old_start, h.new_start);
        h.lines.iter().map(|l| match l.first() {
            Some(b'+') => { let r = (None, Some(n)); n += 1; r }
            Some(b'-') => { let r = (Some(o), None); o += 1; r }
            Some(b'\\') => (None, None),
            _ => { let r = (Some(o), Some(n)); o += 1; n += 1; r }
        }).collect()
    }).collect()
}

fn selected(f: &FilePatch, sel: Sel) -> Vec<Vec<bool>> {
    let nums = numbers(f);
    let has = |ln: (Option<usize>, Option<usize>), side: Side, v: usize| match side { Side::Old => ln.0 == Some(v), Side::New => ln.1 == Some(v) };
    if sel.side == sel.end_side {
        let (lo, hi) = (sel.start.min(sel.end), sel.start.max(sel.end));
        nums.iter().map(|h| h.iter().map(|ln| { let v = if sel.side == Side::Old { ln.0 } else { ln.1 }; v.is_some_and(|v| v >= lo && v <= hi) }).collect()).collect()
    } else {
        // patch order between the two lines, across hunks
        let flat: Vec<(usize, usize, (Option<usize>, Option<usize>))> = nums.iter().enumerate().flat_map(|(hi, h)| h.iter().enumerate().map(move |(li, ln)| (hi, li, *ln))).collect();
        let a = flat.iter().position(|(_, _, ln)| has(*ln, sel.side, sel.start));
        let b = flat.iter().position(|(_, _, ln)| has(*ln, sel.end_side, sel.end));
        let mut out: Vec<Vec<bool>> = nums.iter().map(|h| vec![false; h.len()]).collect();
        if let (Some(a), Some(b)) = (a, b) { for i in a.min(b)..=a.max(b) { out[flat[i].0][flat[i].1] = true; } }
        out
    }
}

/// The line as context (` ` prefix), bytes untouched.
fn as_ctx(l: &[u8]) -> Vec<u8> { let mut v = l.to_vec(); if let Some(c) = v.first_mut() { *c = b' '; } v }

/// Builds a patch containing only the selected changes. None when nothing selected.
pub fn build(f: &FilePatch, sel: Sel, dir: Dir) -> Option<Vec<u8>> {
    let sels = selected(f, sel);
    let mut out: Vec<u8> = f.header.join(&b'\n'); out.push(b'\n');
    let mut emitted = 0; let mut delta: i64 = 0;
    for (hi, h) in f.hunks.iter().enumerate() {
        let mut lines: Vec<Vec<u8>> = vec![]; let mut last_kept_src: Option<usize> = None;
        let (mut changes, mut oc, mut nc) = (0, 0, 0);
        for (li, l) in h.lines.iter().enumerate() {
            let c = l.first().copied().unwrap_or(b' ');
            let s = sels[hi][li];
            let kept: Option<Vec<u8>> = match c {
                b'+' => if s { Some(l.clone()) } else if dir == Dir::Forward { None } else { Some(as_ctx(l)) },
                b'-' => if s { Some(l.clone()) } else if dir == Dir::Forward { Some(as_ctx(l)) } else { None },
                b'\\' => if last_kept_src == Some(li.wrapping_sub(1)) { Some(l.clone()) } else { None },
                _ => Some(l.clone()),
            };
            if let Some(k) = kept {
                match k.first() { Some(b'+') => { nc += 1; if c != b'\\' { changes += 1 } } Some(b'-') => { oc += 1; changes += 1 } Some(b'\\') => {} _ => { oc += 1; nc += 1 } }
                last_kept_src = Some(li);
                lines.push(k);
            }
        }
        if changes == 0 { continue; }
        let (os, ns) = match dir { Dir::Forward => (h.old_start as i64, h.old_start as i64 + delta), Dir::Reverse => (h.new_start as i64 - delta, h.new_start as i64) };
        out.extend_from_slice(format!("@@ -{},{} +{},{} @@", os, oc, ns, nc).as_bytes());
        out.extend_from_slice(&h.tail); out.push(b'\n');
        for l in lines { out.extend_from_slice(&l); out.push(b'\n'); }
        delta += nc as i64 - oc as i64; emitted += 1;
    }
    (emitted > 0).then_some(out)
}

/// Runs git with hardened options: no fsmonitor hook, literal pathspecs, no optional locks, no external diff / textconv.
/// stdin and stdout are raw bytes.
pub fn git_bytes(repo: &Path, args: &[&str], stdin: Option<&[u8]>) -> Result<Vec<u8>, String> {
    git_bytes_limited(repo, args, stdin, Duration::from_secs(300), usize::MAX)
}

/// Like `git_bytes` with a wall-clock timeout (the child is killed) and a cap on captured stdout.
pub fn git_bytes_limited(repo: &Path, args: &[&str], stdin: Option<&[u8]>, timeout: Duration, max_out: usize) -> Result<Vec<u8>, String> {
    let (code, out, err) = git_exec(repo, args, stdin, timeout, max_out, false)?;
    if code == Some(0) { Ok(out) } else { Err(String::from_utf8_lossy(&err).trim().to_string()) }
}

/// The one place git is spawned. Returns (exit code, stdout, stderr) whatever the exit code is (callers like `diff --no-index` treat 1 as success).
/// `hermetic` ignores system/global git config (used outside any repo, e.g. file compare).
pub fn git_exec(repo: &Path, args: &[&str], stdin: Option<&[u8]>, timeout: Duration, max_out: usize, hermetic: bool) -> Result<(Option<i32>, Vec<u8>, Vec<u8>), String> {
    use std::io::Read;
    let mut cmd = Command::new(crate::sys::git_path());
    cmd.arg("--no-pager").arg("--literal-pathspecs").arg("--no-optional-locks")
        .args(["-c", "core.quotepath=off", "-c", "core.fsmonitor=false"]).arg("-C").arg(repo);
    if let Some((first, rest)) = args.split_first() {
        cmd.arg(first);
        if *first == "diff" { cmd.args(["--no-ext-diff", "--no-textconv"]); }
        if *first == "blame" { cmd.arg("--no-textconv"); }
        cmd.args(rest);
    }
    cmd.env_remove("GIT_EXTERNAL_DIFF").env("GIT_TERMINAL_PROMPT", "0")
        .stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    if hermetic { cmd.env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", nib_web::NULL_FILE).env("GIT_CONFIG_SYSTEM", nib_web::NULL_FILE).env_remove("GIT_DIR").env_remove("GIT_WORK_TREE"); }
    #[cfg(windows)] { use std::os::windows::process::CommandExt; cmd.creation_flags(0x08000000); }
    let mut child = cmd.spawn().map_err(|e| format!("git: {e}"))?;
    // stdin, stdout and stderr are pumped on their own threads so a full pipe can never deadlock us.
    let writer = match (stdin, child.stdin.take()) {
        (Some(s), Some(mut si)) => { let data = s.to_vec(); Some(std::thread::spawn(move || { let _ = si.write_all(&data); })) }
        _ => None,
    };
    let mut so = child.stdout.take().ok_or("git: no stdout")?;
    let mut se = child.stderr.take().ok_or("git: no stderr")?;
    let rd = std::thread::spawn(move || { let mut v = vec![]; let n = (&mut so).take(max_out.saturating_add(1) as u64).read_to_end(&mut v); (v, n.is_ok()) });
    let re = std::thread::spawn(move || { let mut v = vec![]; let _ = (&mut se).take(1 << 20).read_to_end(&mut v); v });
    let end = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Ok(s),
            Ok(None) => {
                if std::time::Instant::now() >= end { let _ = child.kill(); let _ = child.wait(); break Err("git timed out".to_string()); }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(e) => { let _ = child.kill(); let _ = child.wait(); break Err(e.to_string()); }
        }
        if max_out != usize::MAX && rd.is_finished() { let _ = child.kill(); }
    };
    if let Some(w) = writer { let _ = w.join(); }
    let (out, _) = rd.join().unwrap_or_default();
    let err = re.join().unwrap_or_default();
    let status = status?;
    if out.len() > max_out { return Err("git output too large".into()); }
    Ok((status.code(), out, err))
}

pub fn git(repo: &Path, args: &[&str], stdin: Option<&str>) -> Result<String, String> {
    git_bytes(repo, args, stdin.map(|s| s.as_bytes())).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// `git <args> --pathspec-from-file=- --pathspec-file-nul` with the paths on stdin (no globbing, no argv limit).
pub fn git_paths(repo: &Path, args: &[&str], paths: &[&str]) -> Result<(), String> {
    let mut a = args.to_vec();
    a.extend(["--pathspec-from-file=-", "--pathspec-file-nul"]);
    let mut input: Vec<u8> = vec![];
    for p in paths { input.extend_from_slice(p.as_bytes()); input.push(0); }
    git_bytes(repo, &a, Some(&input)).map(|_| ())
}

/// Stage / Unstage / Restore for one file's selection.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action { Stage, Unstage, Restore }

pub fn apply(repo: &Path, f: &FilePatch, sel: Sel, action: Action) -> Result<(), String> {
    let dir = if action == Action::Stage { Dir::Forward } else { Dir::Reverse };
    let p = build(f, sel, dir).ok_or("nothing selected")?;
    let mut args = vec!["apply", "--recount", "--whitespace=nowarn"];
    if action != Action::Restore { args.push("--cached"); }
    if dir == Dir::Reverse { args.push("-R"); }
    args.push("-");
    git_bytes(repo, &args, Some(&p)).map(|_| ())
}

/// Finds the line number of the first changed line (+/-) whose text equals `text` in this patch's own numbering.
pub fn locate(f: &FilePatch, plus: bool, text: &str) -> Option<usize> {
    let nums = numbers(f);
    for (h, hn) in f.hunks.iter().zip(nums.iter()) {
        for (l, n) in h.lines.iter().zip(hn.iter()) {
            let want = if plus { b'+' } else { b'-' };
            if l.first() == Some(&want) && &l[1..] == text.as_bytes() { return if plus { n.1 } else { n.0 }; }
        }
    }
    None
}

/// Headless self test against a scratch repository (see main --selftest-git).
#[cfg(feature = "testhooks")]
pub fn selftest(repo: &Path) -> Result<Vec<String>, String> {
    let mut log = vec![];
    let get = |staged: bool| -> Result<Vec<FilePatch>, String> { Ok(split_files(&git_bytes(repo, if staged { &["diff", "--cached", "--no-color"] } else { &["diff", "--no-color"] }, None)?)) };
    let changed = |staged: bool| -> Result<String, String> { Ok(git(repo, if staged { &["diff", "--cached", "-U0", "--no-color"] } else { &["diff", "-U0", "--no-color"] }, None)?.lines().filter(|l| (l.starts_with('+') || l.starts_with('-')) && !l.starts_with("+++") && !l.starts_with("---")).collect::<Vec<_>>().join(" | ")) };
    git(repo, &["reset", "-q"], None)?;
    log.push(format!("start: unstaged = {}", changed(false)?));
    // 1) stage only the NEW line CHANGED16b (new-side line 16)
    let f = get(false)?.into_iter().find(|f| f.path == "f.txt").ok_or("no f.txt")?;
    apply(repo, &f, Sel { side: Side::New, start: 16, end_side: Side::New, end: 16 }, Action::Stage)?;
    log.push(format!("after stage new-line 16: staged = {} || unstaged = {}", changed(true)?, changed(false)?));
    // 2) stage a replaced pair across sides: old 28 .. new 28 (patch order)
    let f = get(false)?.into_iter().find(|f| f.path == "f.txt").ok_or("no f.txt")?;
    apply(repo, &f, Sel { side: Side::Old, start: 28, end_side: Side::New, end: 28 }, Action::Stage)?;
    log.push(format!("after stage 28 pair: staged = {} || unstaged = {}", changed(true)?, changed(false)?));
    // 3) unstage line 28 pair again
    let f = get(true)?.into_iter().find(|f| f.path == "f.txt").ok_or("no f.txt")?;
    let (o, n) = (locate(&f, false, "line28").ok_or("no -line28")?, locate(&f, true, "CHANGED28").ok_or("no +CHANGED28")?);
    log.push(format!("staged patch numbering: -line28 is old {o}, +CHANGED28 is new {n} (shifted by the earlier partial stage)"));
    apply(repo, &f, Sel { side: Side::Old, start: o, end_side: Side::New, end: n }, Action::Unstage)?;
    log.push(format!("after unstage 28 pair: staged = {} || unstaged = {}", changed(true)?, changed(false)?));
    // 4) restore (reject) unstaged line 3 pair from the working tree
    let f = get(false)?.into_iter().find(|f| f.path == "f.txt").ok_or("no f.txt")?;
    let (o, n) = (locate(&f, false, "line3").ok_or("no -line3")?, locate(&f, true, "CHANGED3").ok_or("no +CHANGED3")?);
    apply(repo, &f, Sel { side: Side::Old, start: o, end_side: Side::New, end: n }, Action::Restore)?;
    log.push(format!("after restore 3 pair: staged = {} || unstaged = {}", changed(true)?, changed(false)?));
    log.push(format!("worktree line 3 = {}", std::fs::read_to_string(repo.join("f.txt")).map_err(|e| e.to_string())?.lines().nth(2).unwrap_or("?")));
    // final: clean up the index so the scratch repo is reusable
    git(repo, &["reset", "-q"], None)?;
    Ok(log)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::path::PathBuf;
    pub fn git(repo: &Path, args: &[&str]) -> Result<String, String> { super::git(repo, args, None) }

    /// Scratch repo under the system temp dir, removed on drop.
    pub struct Scratch(pub PathBuf);
    impl Scratch {
        pub fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("nib-f2-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            git(&p, &["init", "-q"]).unwrap();
            for (k, v) in [("user.name", "t"), ("user.email", "t@t"), ("core.autocrlf", "false"), ("commit.gpgsign", "false")] { git(&p, &["config", k, v]).unwrap(); }
            Scratch(p)
        }
        pub fn write(&self, name: &str, b: &[u8]) {
            let f = self.0.join(name);
            if let Some(d) = f.parent() { std::fs::create_dir_all(d).unwrap(); }
            std::fs::write(f, b).unwrap();
        }
        pub fn read(&self, name: &str) -> Vec<u8> { std::fs::read(self.0.join(name)).unwrap() }
        pub fn commit(&self) { git(&self.0, &["add", "-A"]).unwrap(); git(&self.0, &["commit", "-qm", "x"]).unwrap(); }
    }
    impl Drop for Scratch { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }

    fn first_patch(s: &Scratch, staged: bool) -> FilePatch {
        let out = git_bytes(&s.0, if staged { &["diff", "--cached", "--no-color"] } else { &["diff", "--no-color"] }, None).unwrap();
        split_files(&out).into_iter().next().unwrap()
    }

    #[test]
    fn crlf_partial_stage_keeps_crlf() {
        let s = Scratch::new("crlf");
        s.write("f.txt", b"a\r\nb\r\nc\r\nd\r\ne\r\nf\r\n");
        s.commit();
        s.write("f.txt", b"a\r\nB\r\nc\r\nd\r\nE\r\nf\r\n");
        let f = first_patch(&s, false);
        apply(&s.0, &f, Sel { side: Side::Old, start: 2, end_side: Side::New, end: 2 }, Action::Stage).unwrap();
        assert_eq!(git_bytes(&s.0, &["show", ":f.txt"], None).unwrap(), b"a\r\nB\r\nc\r\nd\r\ne\r\nf\r\n");
        assert_eq!(s.read("f.txt"), b"a\r\nB\r\nc\r\nd\r\nE\r\nf\r\n");
    }

    /// Diff tabs read the whole file as context (git::FULL_CTX): one hunk; staging / rejecting a selection still works.
    #[test]
    fn full_context_partial_stage_and_reject() {
        let s = Scratch::new("fullctx");
        let old: String = (1..=40).map(|i| format!("l{i}\n")).collect();
        s.write("f.txt", old.as_bytes());
        s.commit();
        let new = old.replace("l5\n", "L5\n").replace("l35\n", "L35\n");
        s.write("f.txt", new.as_bytes());
        let full = |staged: bool| {
            let a: &[&str] = if staged { &["diff", "--cached", "--no-color", crate::git::FULL_CTX] } else { &["diff", "--no-color", crate::git::FULL_CTX] };
            split_files(&git_bytes(&s.0, a, None).unwrap()).into_iter().next().unwrap()
        };
        let f = full(false);
        assert_eq!(f.hunks.len(), 1);
        apply(&s.0, &f, Sel { side: Side::Old, start: 35, end_side: Side::New, end: 35 }, Action::Stage).unwrap();
        assert_eq!(git_bytes(&s.0, &["show", ":f.txt"], None).unwrap(), old.replace("l35\n", "L35\n").as_bytes());
        let f = full(false);
        apply(&s.0, &f, Sel { side: Side::Old, start: 5, end_side: Side::New, end: 5 }, Action::Restore).unwrap();
        assert_eq!(s.read("f.txt"), old.replace("l35\n", "L35\n").as_bytes());
        let f = full(true);
        apply(&s.0, &f, Sel { side: Side::Old, start: 35, end_side: Side::New, end: 35 }, Action::Unstage).unwrap();
        assert_eq!(git_bytes(&s.0, &["show", ":f.txt"], None).unwrap(), old.as_bytes());
    }

    #[test]
    fn latin1_reject_keeps_bytes() {
        let s = Scratch::new("latin1");
        s.write("f.txt", b"a\nb\ncaf\xe9\nd\n");
        s.commit();
        s.write("f.txt", b"A\nb\ncaf\xe9 \xe8\nd\n");
        let f = first_patch(&s, false);
        apply(&s.0, &f, Sel { side: Side::Old, start: 3, end_side: Side::New, end: 3 }, Action::Restore).unwrap();
        assert_eq!(s.read("f.txt"), b"A\nb\ncaf\xe9\nd\n");
    }

    #[test]
    fn literal_pathspec_with_brackets() {
        let s = Scratch::new("lit");
        s.write("pages/[id].tsx", b"1\n");
        s.write("pages/i.tsx", b"1\n");
        s.commit();
        s.write("pages/[id].tsx", b"2\n");
        s.write("pages/i.tsx", b"2\n");
        git(&s.0, &["checkout", "--", "pages/[id].tsx"]).unwrap();
        assert_eq!(s.read("pages/[id].tsx"), b"1\n");
        assert_eq!(s.read("pages/i.tsx"), b"2\n");
        s.write("pages/[id].tsx", b"3\n");
        git_paths(&s.0, &["add"], &["pages/[id].tsx", "pages/i.tsx"]).unwrap();
        let staged = git(&s.0, &["diff", "--cached", "--name-only"]).unwrap();
        assert_eq!(staged.lines().count(), 2, "{staged}");
        git_paths(&s.0, &["reset", "-q"], &["pages/[id].tsx"]).unwrap();
        assert_eq!(git(&s.0, &["diff", "--cached", "--name-only"]).unwrap().trim(), "pages/i.tsx");
    }

    #[test]
    fn fsmonitor_in_repo_config_does_not_execute() {
        let s = Scratch::new("fsm");
        s.write("a.txt", b"1\n");
        s.commit();
        let marker = std::env::temp_dir().join(format!("nib-f2-fsm-marker-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let m = marker.to_string_lossy().replace('\\', "/");
        git(&s.0, &["config", "core.fsmonitor", &format!("echo ran > '{m}' #")]).unwrap();
        // sanity: plain git does run it
        let mut c = Command::new("git"); c.arg("-C").arg(&s.0).args(["status", "-s"]);
        #[cfg(windows)] { use std::os::windows::process::CommandExt; c.creation_flags(0x08000000); }
        let _ = c.output();
        assert!(marker.exists(), "sanity: raw git should trigger the fsmonitor hook");
        std::fs::remove_file(&marker).unwrap();
        s.write("a.txt", b"2\n");
        crate::git::status(&s.0).unwrap();
        git(&s.0, &["diff"]).unwrap();
        let existed = marker.exists();
        let _ = std::fs::remove_file(&marker);
        assert!(!existed, "fsmonitor hook was executed");
    }
}
