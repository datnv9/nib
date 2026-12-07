//! Compare two arbitrary files (also outside any repository) in a read-only Diff tab.
//! Runs `git diff --no-index` through the hardened `patch::git_exec` (timeout, output cap, hermetic config).
use super::*;
use std::path::Path;

use crate::git::{self, Content, Kind};
use crate::patch;

/// Each file larger than this is refused.
pub const MAX_CMP: u64 = 8 * 1024 * 1024;
/// Marker stored in `DiffTab::commit` for compare tabs (never a valid commit hash).
pub const CMP_TAG: &str = "compare";

/// Arguments of the compare run (after the `-C <dir>` that `git_exec` adds). Paths come after `--`, so a name like `-x` is a file.
pub fn noindex_args<'a>(ctx: &'a str, a: &'a str, b: &'a str) -> Vec<&'a str> {
    vec!["diff", "--no-index", "--no-ext-diff", "--no-textconv", "--no-color", ctx, "--", a, b]
}

/// Exit code 0 = identical, 1 = differences, anything else (2+, killed) = error.
pub fn interpret(code: Option<i32>, out: Vec<u8>, err: &[u8]) -> Content {
    match code {
        Some(0) => Content::Notice("The files are identical".into()),
        Some(1) => {
            if git::is_binary_patch(&out) { Content::Notice("binary file: no text diff available".into()) }
            else if out.len() > git::MAX_DIFF_BYTES { Content::Notice(format!("Diff too large to show ({} MB)", out.len() / 1_048_576)) }
            else { Content::Patch(out) }
        }
        _ => {
            let e = String::from_utf8_lossy(err).trim().to_string();
            Content::Notice(if e.is_empty() { "git diff failed".into() } else { format!("git diff failed: {e}") })
        }
    }
}

/// Title shown on the tab.
pub fn title(a: &Path, b: &Path) -> String { format!("{} \u{2194} {}", name_of(&a.to_path_buf()), name_of(&b.to_path_buf())) }

fn check(p: &Path) -> Result<(), String> {
    let m = std::fs::metadata(p).map_err(|e| format!("Cannot read {}: {e}", p.display()))?;
    if !m.is_file() { return Err(format!("{} is not a regular file", p.display())); }
    if m.len() > MAX_CMP { return Err(format!("{} is too large to compare ({} MB, limit {} MB)", name_of(&p.to_path_buf()), m.len() / 1_048_576, MAX_CMP / 1_048_576)); }
    Ok(())
}

/// Blocking: size checks + git run.
pub fn run(a: &Path, b: &Path) -> Content {
    if let Err(e) = check(a).and_then(|_| check(b)) { return Content::Notice(e); }
    let (sa, sb) = (a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned());
    // run from the temp dir: no repository (and no repo config) is involved whatever the paths are
    let cwd = std::env::temp_dir();
    // whole files as context (the view can show everything); 3 lines when that output is too large
    let go = |ctx: &str| match patch::git_exec(&cwd, &noindex_args(ctx, &sa, &sb), None, std::time::Duration::from_secs(60), git::MAX_DIFF_BYTES + 1, true) {
        Ok((code, out, err)) => interpret(code, out, &err),
        Err(e) if e == "git output too large" => Content::Notice("Diff too large to show".into()),
        Err(e) => Content::Notice(e),
    };
    match go(git::FULL_CTX) {
        Content::Notice(n) if n.starts_with("Diff too large") => go("-U3"),
        c => c,
    }
}

impl Nib {
    /// Open (or re-activate) a read-only compare tab for two files.
    pub(crate) fn compare_files(&mut self, a: PathBuf, b: PathBuf, cx: &mut Context<Self>) {
        let msg = format!("{} \u{2194} {}", a.display(), b.display());
        if let Some(i) = self.tabs.iter().position(|t| t.path == a && t.diff.as_ref().is_some_and(|d| d.commit.as_deref() == Some(CMP_TAG) && d.msg == msg)) { self.activate(i, cx); return; }
        let state = review::new_state(&a, self.diff_full, cx);
        let subs = vec![cx.observe(&state, |_, _, cx| cx.notify())];
        let name = title(&a, &b);
        let d = review::DiffTab { repo: std::env::temp_dir(), path: name.clone(), kind: Kind::Conflict, state, fp: None, sel: None, split: true, notice: Some("Comparing...".into()), msg: msg.clone(), last: None, confirm: None, merge: None, commit: Some(CMP_TAG.into()), _subs: subs };
        let id = { self.tab_seq += 1; self.tab_seq };
        self.tabs.push(Tab {
            id, name, path: a.clone(), buf: Buf::Err(String::new()), scroll: UniformListScrollHandle::new(), hscroll: 0.0, max_w: Rc::new(Cell::new(0.0)),
            sel: Sel::default(), goal: None, hint: None, hl: Rc::new(std::cell::RefCell::new(hl::Hl::new(&a))), diff: Some(d), blame: Default::default(), x: Default::default(),
        });
        self.activate(self.tabs.len() - 1, cx);
        cx.spawn(async move |this, cx| {
            let (a2, b2) = (a.clone(), b.clone());
            let c = cx.background_spawn(async move { run(&a2, &b2) }).await;
            this.update(cx, |t, cx| {
                for tab in t.tabs.iter_mut() {
                    if let Some(d) = tab.diff.as_mut() { if d.commit.as_deref() == Some(CMP_TAG) && d.msg == msg && tab.path == a { review::apply_content(d, c.clone(), cx); } }
                }
                cx.notify();
            }).ok();
        }).detach();
    }

    /// File picker for one file; `then` gets the choice.
    fn pick_one(&mut self, then: impl FnOnce(&mut Nib, PathBuf, &mut Context<Nib>) + 'static, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(ps))) = rx.await {
                if let Some(p) = ps.into_iter().next() { this.update(cx, |t, cx| then(t, clean(p), cx)).ok(); }
            }
        }).detach();
    }

    /// File > Compare Files...: pick the first file, then the second.
    pub(crate) fn compare_pick_two(&mut self, cx: &mut Context<Self>) {
        self.pick_one(|t, a, cx| t.pick_one(move |t, b, cx| t.compare_files(a, b, cx), cx), cx);
    }

    /// File > Compare Active File With...: pick the other file.
    pub(crate) fn compare_pick_with_active(&mut self, cx: &mut Context<Self>) {
        let Some(a) = self.tabs.get(self.active).filter(|t| t.diff.is_none() && !matches!(t.x.view, views::View::Sql(_))).map(|t| t.path.clone()) else {
            self.dialog = Some(Dialog::Msg("Compare".into(), "Open a file first, then choose the file to compare it with.".into()));
            cx.notify();
            return;
        };
        self.pick_one(move |t, b, cx| t.compare_files(a, b, cx), cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn args_put_paths_after_double_dash() {
        let a = noindex_args("-U3", "-x", "b.txt");
        let dd = a.iter().position(|s| *s == "--").unwrap();
        assert_eq!(&a[dd + 1..], &["-x", "b.txt"]);
        assert!(a.contains(&"--no-index") && a.contains(&"--no-ext-diff") && a.contains(&"--no-textconv") && a.contains(&"--no-color") && a.contains(&"-U3"));
    }

    #[test]
    fn exit_codes() {
        assert!(matches!(interpret(Some(0), vec![], b""), Content::Notice(n) if n.contains("identical")));
        assert!(matches!(interpret(Some(1), b"diff --git a b\n".to_vec(), b""), Content::Patch(_)));
        assert!(matches!(interpret(Some(1), b"diff --git a b\nBinary files a and b differ\n".to_vec(), b""), Content::Notice(n) if n.contains("binary")));
        assert!(matches!(interpret(Some(2), vec![], b"fatal: boom\n"), Content::Notice(n) if n.contains("boom")));
        assert!(matches!(interpret(None, vec![], b""), Content::Notice(_)));
    }

    #[test]
    fn title_uses_names() {
        assert_eq!(title(Path::new("C:/x/a.txt"), Path::new("D:/y/b.txt")), "a.txt \u{2194} b.txt");
    }

    #[test]
    fn real_git_outside_repo() {
        let d = std::env::temp_dir().join(format!("nib-cmp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let (a, b, c, big) = (d.join("a.txt"), d.join("b.txt"), d.join("c.txt"), d.join("big.bin"));
        std::fs::write(&a, "one\ntwo\nthree\n").unwrap();
        std::fs::write(&b, "one\n2\nthree\n").unwrap();
        std::fs::write(&c, "one\ntwo\nthree\n").unwrap();
        match run(&a, &b) { Content::Patch(p) => { let t = String::from_utf8_lossy(&p).into_owned(); assert!(t.contains("-two") && t.contains("+2"), "{t}"); } o => panic!("{o:?}") }
        assert!(matches!(run(&a, &c), Content::Notice(n) if n.contains("identical")));
        assert!(matches!(run(&a, &d.join("missing.txt")), Content::Notice(n) if n.contains("Cannot read")));
        std::fs::write(&big, vec![b'x'; (MAX_CMP + 1) as usize]).unwrap();
        assert!(matches!(run(&a, &big), Content::Notice(n) if n.contains("too large")));
        std::fs::write(&c, [0u8, 1, 2, 3]).unwrap();
        assert!(matches!(run(&a, &c), Content::Notice(n) if n.contains("binary")));
        let _ = std::fs::remove_dir_all(&d);
    }
}
