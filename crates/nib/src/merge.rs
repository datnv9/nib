//! 3-way merge view: ours | result | theirs as one virtualized list of aligned rows (ported from the spike).
use super::*;
use crate::git::{self, Kind};
#[cfg(feature = "testhooks")]
use crate::patch::Side;
use crate::patch;

const ROW_H: f32 = 24.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Choice { Unresolved, Ours, Theirs, Both, Base }

impl Choice {
    fn label(self) -> &'static str {
        match self { Choice::Unresolved => "Unresolved", Choice::Ours => "Ours", Choice::Theirs => "Theirs", Choice::Both => "Both", Choice::Base => "Base" }
    }
}

#[derive(Clone, Debug)]
pub struct Conflict { pub ours: Vec<String>, pub base: Vec<String>, pub theirs: Vec<String>, pub choice: Choice }
impl Conflict {
    fn result(&self) -> Vec<String> {
        match self.choice {
            Choice::Unresolved => vec![],
            Choice::Ours => self.ours.clone(),
            Choice::Theirs => self.theirs.clone(),
            Choice::Both => self.ours.iter().chain(self.theirs.iter()).cloned().collect(),
            Choice::Base => self.base.clone(),
        }
    }
}
#[derive(Clone, Debug)]
pub enum Seg { Common(Vec<String>), Conflict(Conflict) }

/// Marker width passed to merge-file (`--marker-size`): wide enough that markdown underlines are not mistaken for markers.
const MARK: usize = 11;

/// Data lines keep their own terminator (`\n`, `\r\n`, or none on the last line); `disp` strips it for display.
fn disp(l: &str) -> String {
    let l = l.strip_suffix('\n').unwrap_or(l);
    l.strip_suffix('\r').unwrap_or(l).to_string()
}

/// Parses `git merge-file --diff3` output (strict state machine, exact markers with our labels).
pub fn parse(text: &str) -> Vec<Seg> {
    let mut segs = vec![];
    let mut common: Vec<String> = vec![];
    let empty = || Conflict { ours: vec![], base: vec![], theirs: vec![], choice: Choice::Unresolved };
    let (open, base_m, mid, close) = (format!("{} ours", "<".repeat(MARK)), format!("{} base", "|".repeat(MARK)), "=".repeat(MARK), format!("{} theirs", ">".repeat(MARK)));
    let (mut part, mut c) = (0u8, empty());
    for line in text.split_inclusive('\n') {
        let l = line.strip_suffix('\n').unwrap_or(line);
        let l = l.strip_suffix('\r').unwrap_or(l);
        match part {
            0 if l == open => {
                if !common.is_empty() { segs.push(Seg::Common(std::mem::take(&mut common))); }
                part = 1;
                c = empty();
            }
            0 => common.push(line.to_string()),
            1 if l == base_m => part = 2,
            2 if l == mid => part = 3,
            3 if l == close => { segs.push(Seg::Conflict(c.clone())); part = 0; }
            1 => c.ours.push(line.to_string()),
            2 => c.base.push(line.to_string()),
            _ => c.theirs.push(line.to_string()),
        }
    }
    if !common.is_empty() { segs.push(Seg::Common(common)); }
    segs
}

const EMPTY_BLOB: &str = "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391";

/// ours/base/theirs straight from index stages 2/1/3 via `merge-file --object-id` (no temp files, bytes never decoded
/// by git helpers). Refuses binary / failed merges and non-UTF-8 text.
fn load_segs(repo: &std::path::Path, path: &str) -> Result<(Vec<Seg>, bool), String> {
    let (ours, theirs, base) = (format!(":2:{path}"), format!(":3:{path}"), format!(":1:{path}"));
    patch::git(repo, &["rev-parse", "--verify", "-q", &ours], None).map_err(|_| "No 'ours' version (deleted on one side): resolve with git".to_string())?;
    patch::git(repo, &["rev-parse", "--verify", "-q", &theirs], None).map_err(|_| "No 'theirs' version (deleted on one side): resolve with git".to_string())?;
    let base = if patch::git(repo, &["rev-parse", "--verify", "-q", &base], None).is_ok() { base } else { EMPTY_BLOB.to_string() };
    let size = MARK.to_string();
    let args = ["merge-file", "-p", "--diff3", "--object-id", "--marker-size", &size, "-L", "ours", "-L", "base", "-L", "theirs", &ours, &base, &theirs];
    let out = merge_file(repo, &args)?;
    let text = String::from_utf8(out).map_err(|_| "The file is not valid UTF-8 text: resolve it with git or an external merge tool".to_string())?;
    let crlf = text.contains("\r\n");
    Ok((parse(&text), crlf))
}

/// merge-file exits with the conflict count (0..=127); anything else (binary, error) is a failure.
fn merge_file(repo: &std::path::Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut cmd = std::process::Command::new(crate::sys::git_path());
    cmd.arg("--no-pager").arg("--no-optional-locks").args(["-c", "core.fsmonitor=false"]).arg("-C").arg(repo).args(args)
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    #[cfg(windows)] { use std::os::windows::process::CommandExt; cmd.creation_flags(0x08000000); }
    let out = cmd.output().map_err(|e| format!("git: {e}"))?;
    match out.status.code() {
        Some(c) if (0..128).contains(&c) => Ok(out.stdout),
        _ => {
            let e = String::from_utf8_lossy(&out.stderr);
            let e = e.trim();
            Err(if e.is_empty() { "git merge-file failed".to_string() } else if e.to_lowercase().contains("binary") { "Binary file: cannot merge here. Resolve it with git (git checkout --ours/--theirs)".to_string() } else { e.to_string() })
        }
    }
}

type Cell1 = Option<(usize, String)>;

#[derive(Clone)]
pub enum Row {
    Header { k: usize, total: usize, choice: Choice },
    Line { ours: Cell1, result: Cell1, theirs: Cell1, conflict: Option<Choice> },
}

pub struct MergeState {
    pub segs: Vec<Seg>,
    pub rows: Arc<Vec<Row>>,
    conflict_rows: Vec<usize>,
    pub scroll: UniformListScrollHandle,
    crlf: bool,
    next: usize,
    hl: Rc<std::cell::RefCell<hl::Hl>>,
}

impl MergeState {
    pub fn load(repo: &std::path::Path, path: &str) -> Result<Self, String> {
        let (segs, crlf) = load_segs(repo, path)?;
        let mut m = Self { segs, rows: Arc::new(vec![]), conflict_rows: vec![], scroll: UniformListScrollHandle::new(), crlf, next: 0, hl: Rc::new(std::cell::RefCell::new(hl::Hl::new(&repo.join(path)))) };
        m.rebuild();
        Ok(m)
    }

    fn total(&self) -> usize { self.segs.iter().filter(|s| matches!(s, Seg::Conflict(_))).count() }
    fn unresolved(&self) -> usize { self.segs.iter().filter(|s| matches!(s, Seg::Conflict(c) if c.choice == Choice::Unresolved)).count() }

    fn rebuild(&mut self) {
        let (mut rows, mut conflict_rows) = (vec![], vec![]);
        let (mut no, mut nr, mut nt) = (1usize, 1usize, 1usize);
        let total = self.total();
        let mut k = 0;
        for s in &self.segs {
            match s {
                Seg::Common(ls) => for l in ls {
                    let d = disp(l);
                    rows.push(Row::Line { ours: Some((no, d.clone())), result: Some((nr, d.clone())), theirs: Some((nt, d)), conflict: None });
                    no += 1; nr += 1; nt += 1;
                },
                Seg::Conflict(c) => {
                    conflict_rows.push(rows.len());
                    rows.push(Row::Header { k, total, choice: c.choice });
                    let res = c.result();
                    let n = c.ours.len().max(c.theirs.len()).max(res.len()).max(1);
                    for i in 0..n {
                        rows.push(Row::Line {
                            ours: c.ours.get(i).map(|l| (no + i, disp(l))),
                            result: res.get(i).map(|l| (nr + i, disp(l))),
                            theirs: c.theirs.get(i).map(|l| (nt + i, disp(l))),
                            conflict: Some(c.choice),
                        });
                    }
                    no += c.ours.len(); nr += res.len(); nt += c.theirs.len(); k += 1;
                }
            }
        }
        self.rows = Arc::new(rows);
        self.conflict_rows = conflict_rows;
    }

    fn choose(&mut self, k: usize, choice: Choice) {
        let mut i = 0;
        for s in self.segs.iter_mut() { if let Seg::Conflict(c) = s { if i == k { c.choice = choice; } i += 1; } }
        self.rebuild();
    }

    fn choose_all(&mut self, choice: Choice) {
        for s in self.segs.iter_mut() { if let Seg::Conflict(c) = s { c.choice = choice; } }
        self.rebuild();
    }

    fn goto_next(&mut self) {
        let n = self.conflict_rows.len();
        if n == 0 { return; }
        let choices: Vec<Choice> = self.segs.iter().filter_map(|s| if let Seg::Conflict(c) = s { Some(c.choice) } else { None }).collect();
        let start = self.next % n;
        let k = (0..n).map(|j| (start + j) % n).find(|&k| choices[k] == Choice::Unresolved).unwrap_or(start);
        self.scroll.scroll_to_item(self.conflict_rows[k], ScrollStrategy::Top);
        self.next = k + 1;
    }

    /// Result text: every line keeps its own ending; a missing ending is added only between lines (never after the last).
    fn text(&self) -> String {
        let eol = if self.crlf { "\r\n" } else { "\n" };
        let mut all: Vec<String> = vec![];
        for s in &self.segs {
            match s { Seg::Common(ls) => all.extend(ls.iter().cloned()), Seg::Conflict(c) => all.extend(c.result()) }
        }
        let n = all.len();
        let mut out = String::new();
        for (i, l) in all.iter().enumerate() {
            out.push_str(l);
            if i + 1 < n && !l.ends_with('\n') { out.push_str(eol); }
        }
        out
    }
}

fn merge_of(this: &mut Nib, i: usize) -> Option<&mut MergeState> {
    this.tabs.get_mut(i).and_then(|t| t.diff.as_mut()).and_then(|d| d.merge.as_mut())
}

impl Nib {
    pub fn merge_choose(&mut self, i: usize, k: Option<usize>, choice: Choice, cx: &mut Context<Self>) {
        if let Some(m) = merge_of(self, i) { match k { Some(k) => m.choose(k, choice), None => m.choose_all(choice) } }
        cx.notify();
    }

    pub fn merge_next(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some(m) = merge_of(self, i) { m.goto_next(); }
        cx.notify();
    }

    fn merge_msg(&mut self, i: usize, s: String) {
        if let Some(d) = self.tabs.get_mut(i).and_then(|t| t.diff.as_mut()) { d.msg = s; }
    }

    /// Save the merged result into the working file and `git add` it (all conflicts must be chosen).
    pub fn merge_save(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(d) = self.tabs.get(i).and_then(|t| t.diff.as_ref()) else { return };
        let (repo, path) = (d.repo.clone(), d.path.clone());
        let Some(m) = d.merge.as_ref() else { return };
        if m.unresolved() > 0 { let n = m.unresolved(); self.merge_msg(i, format!("{n} conflict(s) still unresolved")); cx.notify(); return; }
        let text = m.text();
        let r = crate::buf::atomic_write_bytes(&repo.join(&path), text.as_bytes()).and_then(|_| git::run(&repo, &["add", "--", &path]));
        self.merge_done(i, r, cx);
    }

    /// Mark the working file as resolved as it is (`git add`). Never rewrites the file; refuses while conflict markers remain.
    pub fn merge_mark(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(d) = self.tabs.get(i).and_then(|t| t.diff.as_ref()) else { return };
        let (repo, path) = (d.repo.clone(), d.path.clone());
        let bytes = match std::fs::read(repo.join(&path)) { Ok(b) => b, Err(e) => { self.merge_msg(i, format!("Cannot read the file: {e}")); cx.notify(); return; } };
        let marker = |l: &[u8]| { let l = l.strip_suffix(b"\r").unwrap_or(l); l.starts_with(b"<<<<<<< ") || l.starts_with(b">>>>>>> ") || l == b"<<<<<<<" || l == b">>>>>>>" };
        if bytes.split(|&b| b == b'\n').any(marker) {
            self.merge_msg(i, "The file still contains conflict markers; choose a side or edit it first".into());
            cx.notify();
            return;
        }
        let r = git::run(&repo, &["add", "--", &path]);
        self.merge_done(i, r, cx);
    }

    fn merge_done(&mut self, i: usize, r: Result<(), String>, cx: &mut Context<Self>) {
        match r {
            Ok(()) => {
                if let Some(d) = self.tabs.get(i).and_then(|t| t.diff.as_ref()) { self.sel_change = Some((d.path.clone(), Kind::Staged)); }
                self.close_tab(i, cx);
                self.refresh_git(cx);
            }
            Err(e) => { self.merge_msg(i, format!("Failed: {e}")); cx.notify(); }
        }
    }

    pub fn merge_view(&self, i: usize, p: Palette, cx: &mut Context<Self>) -> Div {
        let Some(d) = self.tabs.get(i).and_then(|t| t.diff.as_ref()) else { return div() };
        let Some(m) = d.merge.as_ref() else { return div() };
        let btn = move |id: &'static str, label: &str, primary: bool| {
            div().id(id).h(px(26.)).px_3().flex().flex_none().items_center().rounded(px(RADIUS - 3.0)).text_xs().cursor_pointer().border_1()
                .border_color(if primary { p.accent } else { p.border })
                .when(primary, |d| d.bg(p.accent).text_color(rgb(0xffffff)))
                .when(!primary, |d| d.text_color(p.fg).hover(|d| d.bg(p.hover)))
                .child(label.to_string())
        };
        let (total, un) = (m.total(), m.unresolved());
        let bar = h_flex().flex_none().flex_wrap().gap_2().p_2().items_center().border_b_1().border_color(p.border)
            .child(div().text_sm().text_color(p.fg).child(format!("{}  -  {} conflict{}, {} unresolved", d.path, total, if total == 1 { "" } else { "s" }, un)))
            .child(div().flex_1().min_w_0().truncate().text_xs().text_color(p.fg_dim).child(d.msg.clone()))
            .child(btn("m-next", "Next conflict", false).on_click(cx.listener(move |this, _, _, cx| this.merge_next(i, cx))))
            .child(btn("m-allo", "All ours", false).on_click(cx.listener(move |this, _, _, cx| this.merge_choose(i, None, Choice::Ours, cx))))
            .child(btn("m-allt", "All theirs", false).on_click(cx.listener(move |this, _, _, cx| this.merge_choose(i, None, Choice::Theirs, cx))))
            .child(btn("m-mark", "Mark resolved", false).on_click(cx.listener(move |this, _, _, cx| this.merge_mark(i, cx))))
            .child(btn("m-save", "Save result + git add", true).on_click(cx.listener(move |this, _, _, cx| this.merge_save(i, cx))));
        let ours_bg: Hsla = rgba(0x40c8ae33).into();
        let theirs_bg: Hsla = rgba(0x40a6ff33).into();
        let head = |label: &str, tint: Option<Hsla>| div().flex_1().min_w_0().h_full().px_3().flex().items_center().text_xs().text_color(p.fg_dim)
            .border_l_1().border_color(p.border).when_some(tint, |d, t| d.bg(t)).child(label.to_string());
        let cols = h_flex().flex_none().h(px(26.)).border_b_1().border_color(p.border)
            .child(head("Ours (current)", Some(ours_bg))).child(head("Result", None)).child(head("Theirs (incoming)", Some(theirs_bg)));
        let n = m.rows.len();
        let list = uniform_list("merge-rows", n, cx.processor(move |this: &mut Nib, range: std::ops::Range<usize>, _w, cx| {
            let Some(m) = this.tabs.get(i).and_then(|t| t.diff.as_ref()).and_then(|d| d.merge.as_ref()) else { return vec![] };
            let rows: Vec<(usize, Row)> = range.filter_map(|ix| m.rows.get(ix).cloned().map(|r| (ix, r))).collect();
            let pick = |f: &dyn Fn(&Row) -> Cell1| -> Vec<(usize, String)> { rows.iter().map(|(_, r)| (0usize, f(r).map(|c| c.1).unwrap_or_default())).collect() };
            let get = |r: &Row, c: usize| -> Cell1 { match r { Row::Line { ours, result, theirs, .. } => [ours, result, theirs][c].clone(), _ => None } };
            let (so, sr, st) = {
                let mut h = m.hl.borrow_mut();
                (h.spans(&pick(&|r| get(r, 0))), h.spans(&pick(&|r| get(r, 1))), h.spans(&pick(&|r| get(r, 2))))
            };
            let mut so = so.into_iter(); let mut sr = sr.into_iter(); let mut st = st.into_iter();
            let mut out = vec![];
            for (ix, row) in rows {
                let (a, b, c) = (so.next().unwrap_or_default(), sr.next().unwrap_or_default(), st.next().unwrap_or_default());
                match row {
                    Row::Header { k, total, choice } => {
                        let mk = |id: &'static str, label: &'static str, ch: Choice| {
                            small_btn((id, k), label, false, p).h(px(20.)).px_2().bg(p.editor).border_color(p.border)
                                .on_click(cx.listener(move |this, _, _, cx| this.merge_choose(i, Some(k), ch, cx)))
                        };
                        let state_col = if choice == Choice::Unresolved { p.warn } else { p.fg_dim };
                        out.push(h_flex().id(("mh", ix)).w_full().h(px(ROW_H)).px_3().gap_2().items_center().text_xs().bg(p.hover)
                            .child(div().text_color(p.fg).child(format!("Conflict {}/{}", k + 1, total)))
                            .child(div().w(px(100.)).text_color(state_col).child(if choice == Choice::Unresolved { "Unresolved".to_string() } else { format!("Resolved: {}", choice.label()) }))
                            .child(mk("mb-o", "Ours", Choice::Ours)).child(mk("mb-t", "Theirs", Choice::Theirs)).child(mk("mb-b", "Both", Choice::Both))
                            .child(mk("mb-s", "Base", Choice::Base)).child(mk("mb-r", "Reset", Choice::Unresolved))
                            .into_any_element());
                    }
                    Row::Line { ours, result, theirs, conflict } => {
                        let (bo, br, bt) = match conflict {
                            Some(ch) => (Some(ours_bg), Some(if ch == Choice::Unresolved { p.warn.opacity(0.14) } else { Hsla::from(rgba(0x2ea04326)) }), Some(theirs_bg)),
                            None => (None, None, None),
                        };
                        let cell = |c: &Cell1, bg: Option<Hsla>, sp: hl::Spans| {
                            h_flex().flex_1().min_w_0().h_full().overflow_hidden().items_center().border_l_1().border_color(p.border)
                                .when_some(bg, |d, bg| d.bg(bg))
                                .child(div().w(px(40.)).flex_none().pr_2().text_right().text_color(p.fg_dim).child(c.as_ref().map(|t| t.0.to_string()).unwrap_or_default()))
                                .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_color(p.fg)
                                    .child(c.as_ref().map(|t| styled_line(&t.1, sp, &p)).unwrap_or_else(|| div().into_any_element())))
                        };
                        out.push(h_flex().id(("ml", ix)).w_full().h(px(ROW_H)).items_center().font_family(theme::mono_font()).text_size(px(FONT_PX - 1.0))
                            .child(cell(&ours, bo, a)).child(cell(&result, br, b)).child(cell(&theirs, bt, c)).into_any_element());
                    }
                }
            }
            out
        })).size_full().track_scroll(&m.scroll);
        v_flex().flex_1().min_h_0().child(bar).child(cols)
            .child(div().relative().flex_1().min_h_0().child(list).child(Scrollbar::vertical(&m.scroll)))
    }

    // ---------------- hidden test hooks (--script=...) ----------------
    /// dopen:<s|u|t|c>:<path> dsel:<o|n>:<start>-<o|n>:<end> dact:<stage|unstage|reject|stageall|unstageall|discard>
    /// mch:<k>:<ours|theirs|both|base|reset> mall:<ours|theirs> mnext msave mmark gitstate:<outfile> quit
    #[cfg(feature = "testhooks")]
    pub fn test_cmd(&mut self, name: &str, arg: &str, cx: &mut Context<Self>) -> Option<u64> {
        let i = self.active;
        let choice = |s: &str| match s { "ours" => Choice::Ours, "theirs" => Choice::Theirs, "both" => Choice::Both, "base" => Choice::Base, _ => Choice::Unresolved };
        match name {
            "dopen" => {
                let (k, path) = arg.split_once(':').unwrap_or(("u", arg));
                let kind = match k { "s" => Kind::Staged, "t" => Kind::Untracked, "c" => Kind::Conflict, _ => Kind::Unstaged };
                self.open_diff_for(path.to_string(), kind, cx);
                return Some(500);
            }
            "dsel" => {
                let side = |s: &str| if s == "o" { Side::Old } else { Side::New };
                let parts: Vec<&str> = arg.split(|c| c == ':' || c == '-').collect();
                if let (Some(d), [s1, a, s2, b]) = (self.tabs.get_mut(i).and_then(|t| t.diff.as_mut()), parts.as_slice()) {
                    d.sel = Some(patch::Sel { side: side(s1), start: a.parse().unwrap_or(1), end_side: side(s2), end: b.parse().unwrap_or(1) });
                }
            }
            "dact" => {
                use review::FileOp;
                match arg {
                    "stage" => self.diff_sel_action(i, patch::Action::Stage, cx),
                    "unstage" => self.diff_sel_action(i, patch::Action::Unstage, cx),
                    "reject" => self.diff_sel_action(i, patch::Action::Restore, cx),
                    "stageall" => self.diff_file_op(i, FileOp::StageAll, cx),
                    "unstageall" => self.diff_file_op(i, FileOp::UnstageAll, cx),
                    "discard" => self.diff_file_op(i, FileOp::Discard, cx),
                    _ => {}
                }
                return Some(600);
            }
            "mch" => { let (k, c) = arg.split_once(':').unwrap_or(("0", "reset")); self.merge_choose(i, k.parse().ok(), choice(c), cx); }
            "mall" => self.merge_choose(i, None, choice(arg), cx),
            "mnext" => self.merge_next(i, cx),
            "msave" => { self.merge_save(i, cx); return Some(600); }
            "mmark" => { self.merge_mark(i, cx); return Some(600); }
            "gitstate" => {
                if let Some(repo) = self.git_root.clone() {
                    let mut s = String::new();
                    for (t, a) in [("STATUS", vec!["status", "--porcelain"]), ("CACHED", vec!["diff", "--cached", "--no-color"]), ("WORKTREE", vec!["diff", "--no-color"])] {
                        s.push_str(&format!("=== {t}\n{}\n", patch::git(&repo, &a, None).unwrap_or_else(|e| e)));
                    }
                    s.push_str(&format!("=== TABS {}\n", self.tabs.len()));
                    let _ = std::fs::write(arg, s);
                }
            }
            "quit" => cx.quit(),
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{load_segs, Choice, MergeState, Seg};
    use std::{rc::Rc, sync::Arc};
    use super::UniformListScrollHandle;
    use crate::hl;
    use crate::patch::tests::{git, Scratch};

    /// base committed, then `side` branch edits with `theirs`, current branch with `ours`; merge left conflicted.
    fn conflict(s: &Scratch, name: &str, base: &[u8], ours: &[u8], theirs: &[u8]) {
        s.write(name, base);
        s.commit();
        git(&s.0, &["checkout", "-q", "-b", "side"]).unwrap();
        s.write(name, theirs);
        s.commit();
        git(&s.0, &["checkout", "-q", "-"]).unwrap();
        s.write(name, ours);
        s.commit();
        let _ = git(&s.0, &["merge", "-q", "side"]);
    }

    #[test]
    fn markdown_underline_inside_conflict_and_no_temp_files() {
        let s = Scratch::new("md");
        conflict(&s, "a.md", b"Title\nB\nend\n", b"Title\n=======\nX\nend\n", b"Title\nY\nend\n");
        let (segs, crlf) = load_segs(&s.0, "a.md").unwrap();
        assert!(!crlf);
        let c = segs.iter().find_map(|g| if let Seg::Conflict(c) = g { Some(c) } else { None }).expect("conflict");
        assert_eq!(c.ours, vec!["=======\n".to_string(), "X\n".to_string()]);
        assert_eq!(c.theirs, vec!["Y\n".to_string()]);
        assert!(!std::env::temp_dir().join(format!("nib-merge-{}", std::process::id())).exists());
        // result keeps endings and the trailing newline
        let mut m = MergeState { segs, rows: Arc::new(vec![]), conflict_rows: vec![], scroll: UniformListScrollHandle::new(), crlf, next: 0, hl: Rc::new(std::cell::RefCell::new(hl::Hl::new(&s.0.join("a.md")))) };
        m.choose_all(Choice::Ours);
        assert_eq!(m.text(), "Title\n=======\nX\nend\n");
    }

    #[test]
    fn markdown_setext_heading_in_common_text_is_kept() {
        let s = Scratch::new("md2");
        conflict(&s, "a.md", b"Head\n=====\nB\n", b"Head\n=====\nX\n", b"Head\n=====\nY\n");
        let (segs, _) = load_segs(&s.0, "a.md").unwrap();
        let Seg::Common(c) = &segs[0] else { panic!("first seg") };
        assert_eq!(c, &vec!["Head\n".to_string(), "=====\n".to_string()]);
        assert_eq!(segs.len(), 2);
    }

    #[test]
    fn binary_conflict_refuses() {
        let s = Scratch::new("bin");
        conflict(&s, "b.bin", b"\0A\n", b"\0B\n", b"\0C\n");
        assert!(load_segs(&s.0, "b.bin").is_err());
    }

    #[test]
    fn crlf_lines_keep_their_endings() {
        let s = Scratch::new("crlfm");
        conflict(&s, "c.txt", b"a\r\nB\r\nz\r\n", b"a\r\nX\r\nz\r\n", b"a\r\nY\r\nz");
        let (segs, crlf) = load_segs(&s.0, "c.txt").unwrap();
        assert!(crlf);
        let mut m = MergeState { segs, rows: Arc::new(vec![]), conflict_rows: vec![], scroll: UniformListScrollHandle::new(), crlf, next: 0, hl: Rc::new(std::cell::RefCell::new(hl::Hl::new(&s.0.join("c.txt")))) };
        m.choose_all(Choice::Theirs);
        assert_eq!(m.text(), "a\r\nY\r\nz\r\n");
    }
}
