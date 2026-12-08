//! Git UI: Changes list (sidebar) and diff tabs (split/unified, line stage/unstage/reject).
use super::*;
use gpui_kit::component::diff::{Diff, DiffEvent, DiffFile, DiffMode, DiffSide, DiffState};

use crate::git::{self, Change, Content, Kind};
use crate::patch::{self, Action};
use std::path::Path;
use crate::hl::KColor as _;

#[derive(Clone, Copy, PartialEq)]
pub enum Confirm { Reject, Discard }

#[derive(Clone, Copy, PartialEq)]
pub enum FileOp { StageAll, UnstageAll, Discard }

#[derive(Clone, Copy)]
pub enum CRow { Head(Kind, usize), Item(usize) }

pub struct DiffTab {
    pub repo: PathBuf,
    pub path: String,
    pub kind: Kind,
    pub state: Entity<DiffState>,
    pub fp: Option<patch::FilePatch>,
    pub sel: Option<patch::Sel>,
    pub split: bool,
    pub notice: Option<String>,
    pub msg: String,
    pub last: Option<Content>,
    pub confirm: Option<Confirm>,
    pub merge: Option<crate::merge::MergeState>,
    /// Read-only view of one file in a commit (opened from blame); kind is Conflict so no stage/reject buttons show.
    pub commit: Option<String>,
    pub _subs: Vec<Subscription>,
}

/// Syntax highlighter for a diff of `path`, using Nib's own grammars and VS Code colours of the current theme.
pub(crate) fn syntax_for(path: &Path) -> impl Fn(&str, &str) -> Vec<(std::ops::Range<usize>, HighlightStyle)> + Send + Sync + 'static {
    let lang = crate::hl::detect(path);
    move |_, text| {
        let p = theme::syntax_palette();
        crate::hl::highlight_block(lang, text).into_iter()
            .filter_map(|(r, k)| k.color(&p).map(|c| (r, HighlightStyle { color: Some(c), ..Default::default() })))
            .collect()
    }
}

/// Unchanged lines shown around each change; None = the whole file (diffs carry full context, see `git::FULL_CTX`).
pub(crate) fn context_for(full: bool) -> Option<usize> { if full { None } else { Some(3) } }

/// New split diff state highlighted as `path`, showing the whole file or only the changes.
pub(crate) fn new_state(path: &Path, full: bool, cx: &mut App) -> Entity<DiffState> {
    let f = syntax_for(path);
    cx.new(|cx| DiffState::new([], cx).with_mode(DiffMode::Split).with_context_lines(context_for(full)).with_syntax_highlighter(f))
}

/// (Re)load a diff tab from git; leaves the view untouched when the content did not change.
fn load_diff(d: &mut DiffTab, cx: &mut App) {
    if d.kind == Kind::Conflict { return; }
    let c = git::content(&d.repo, &d.path, d.kind);
    apply_content(d, c, cx);
}

/// Shows already-loaded content; leaves the view untouched when it did not change.
pub(crate) fn apply_content(d: &mut DiffTab, c: Content, cx: &mut App) {
    if d.last.as_ref() == Some(&c) { return; }
    d.last = Some(c.clone());
    d.notice = None;
    d.fp = None;
    d.sel = None;
    let files = match c {
        Content::Patch(t) => {
            d.fp = patch::split_files(&t).into_iter().next();
            DiffFile::parse(&String::from_utf8_lossy(&t)).unwrap_or_default()
        }
        Content::Conflict(t) => DiffFile::parse_conflicts(d.path.clone(), &t).map(|f| vec![f]).unwrap_or_default(),
        Content::Notice(n) => { d.notice = Some(n); vec![] }
    };
    d.state.update(cx, |s, cx| s.set_files(files, cx));
}

pub type Deco = std::collections::HashMap<String, char>;

fn rank(c: char) -> u8 { match c { '!' => 5, 'M' => 4, 'A' => 3, 'D' => 2, 'U' => 1, _ => 0 } }

/// Tree decorations from a status list: file -> strongest code, folder -> strongest code below. Built off the UI thread.
/// Allocates only for new / upgraded keys and stops at the first ancestor that already carries an equal or stronger code
/// (ancestors are always at least as strong as their children, so everything above it is done too).
pub fn build_deco(v: &[Change]) -> (Deco, Deco) {
    let (mut deco, mut dots): (Deco, Deco) = Default::default();
    for c in v {
        match deco.get_mut(c.path.as_str()) {
            Some(e) => { if rank(c.code) > rank(*e) { *e = c.code; } }
            None => { deco.insert(c.path.clone(), c.code); }
        }
        let mut end = c.path.len();
        while let Some(i) = c.path[..end].rfind('/') {
            end = i;
            let dir = &c.path[..end];
            match dots.get_mut(dir) {
                Some(e) => { if rank(c.code) > rank(*e) { *e = c.code; } else { break; } }
                None => { dots.insert(dir.to_string(), c.code); }
            }
        }
    }
    (deco, dots)
}

impl Nib {
    pub fn init_git(&mut self) {
        self.git_root = self.root.as_ref().and_then(|r| git::find_repo_root(r));
    }

    /// Loads one diff tab's content off the UI thread and applies it when done.
    fn spawn_load(repo: PathBuf, path: String, kind: Kind, commit: Option<String>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let (r2, p2) = (repo.clone(), path.clone());
            let c2 = commit.clone();
            let c = cx.background_spawn(async move { match &c2 { Some(h) => git::commit_content(&r2, h, &p2), None => git::content(&r2, &p2, kind) } }).await;
            this.update(cx, |t, cx| {
                for tab in t.tabs.iter_mut() {
                    if let Some(d) = tab.diff.as_mut() { if d.path == path && d.kind == kind && d.repo == repo && d.commit == commit { apply_content(d, c.clone(), cx); } }
                }
                cx.notify();
            }).ok();
        }).detach();
    }

    /// Re-read status (off the UI thread) and reload open diff tabs. Called on focus and after actions only.
    pub fn refresh_git(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.git_root.clone() else { return };
        self.check_external(cx);
        if self.git_trust != Some(true) { cx.notify(); return; }
        let jobs: Vec<(PathBuf, String, Kind)> = self.tabs.iter().filter_map(|t| t.diff.as_ref()).filter(|d| d.kind != Kind::Conflict && d.commit.is_none()).map(|d| (d.repo.clone(), d.path.clone(), d.kind)).collect();
        for (r, p, k) in jobs { Self::spawn_load(r, p, k, None, cx); }
        // compares against the working tree (`<hash>..`) follow the files on disk too
        let wt: Vec<(PathBuf, String, Kind, String)> = self.tabs.iter().filter_map(|t| t.diff.as_ref()).filter_map(|d| d.commit.as_ref().filter(|c| c.ends_with("..") && !c.ends_with("...")).map(|c| (d.repo.clone(), d.path.clone(), d.kind, c.clone()))).collect();
        for (r, p, k, c) in wt { Self::spawn_load(r, p, k, Some(c), cx); }
        self.blame_touch(0, false, cx);
        if self.side_changes { self.gv_reload(cx); }
        if self.git_busy { self.git_again = true; return; }
        self.git_busy = true;
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { git::status(&repo).map(|v| { let (d, o) = build_deco(&v); (v, d, o) }) }).await;
            this.update(cx, |t, cx| {
                t.git_busy = false;
                match r {
                    Ok((v, d, o)) => { t.set_changes(v, d, o); t.git_err = None; }
                    Err(_) if nib_web::gitbin::find().is_none() => {
                        t.git_err = Some("Git is not installed. Click here to get it.".into());
                        if !t.git_offered && t.dialog.is_none() { t.git_offered = true; t.dialog = Some(crate::Dialog::GetGit); }
                    }
                    Err(e) => t.git_err = Some(e),
                }
                if t.git_again { t.git_again = false; t.refresh_git(cx); }
                cx.notify();
            }).ok();
        }).detach();
        cx.notify();
    }

    fn set_changes(&mut self, v: Vec<Change>, deco: Deco, dots: Deco) {
        self.deco = deco;
        self.dots = dots;
        self.changes = v;
        self.rebuild_crows();
    }

    /// Group header rows + item rows (items of collapsed groups are hidden).
    pub fn rebuild_crows(&mut self) {
        let mut rows = vec![];
        let mut last: Option<Kind> = None;
        for (i, c) in self.changes.iter().enumerate() {
            if last != Some(c.kind) {
                last = Some(c.kind);
                rows.push(CRow::Head(c.kind, self.changes.iter().filter(|x| x.kind == c.kind).count()));
            }
            if self.ch_coll & (1 << c.kind.order()) == 0 { rows.push(CRow::Item(i)); }
        }
        self.crows = rows;
    }

    /// Single-file stage / unstage from a row button.
    pub fn file_op(&mut self, path: &str, kind: Kind, cx: &mut Context<Self>) {
        let Some(repo) = self.git_root.clone() else { return };
        if self.git_trust != Some(true) { return; }
        let args: &[&str] = match kind { Kind::Staged => &["reset", "-q"], _ => &["add"] };
        self.git_op_err = patch::git_paths(&repo, args, &[path]).err();
        self.refresh_git(cx);
    }

    /// Confirmed discard of one file from the Changes list (untracked -> delete, else checkout).
    pub fn discard_file(&mut self, path: &str, kind: Kind, cx: &mut Context<Self>) {
        let Some(repo) = self.git_root.clone() else { return };
        if self.git_trust != Some(true) { return; }
        let r = if kind == Kind::Untracked { std::fs::remove_file(repo.join(path)).map_err(|e| e.to_string()) } else { git::run(&repo, &["checkout", "--", path]) };
        self.git_op_err = r.err();
        self.refresh_git(cx);
    }

    pub fn open_diff(&mut self, idx: usize, cx: &mut Context<Self>) {
        let Some(c) = self.changes.get(idx).cloned() else { return };
        self.open_diff_for(c.path, c.kind, cx);
    }

    pub fn open_diff_for(&mut self, path: String, kind: Kind, cx: &mut Context<Self>) {
        let Some(repo) = self.git_root.clone() else { return };
        if self.git_trust != Some(true) { return; }
        self.sel_change = Some((path.clone(), kind));
        if let Some(i) = self.tabs.iter().position(|t| t.diff.as_ref().is_some_and(|d| d.path == path && d.kind == kind && d.commit.is_none())) { self.activate(i, cx); return; }
        let state = new_state(&repo.join(&path), self.diff_full, cx);
        let subs = vec![
            cx.observe(&state, |_, _, cx| cx.notify()),
            cx.subscribe(&state, |this, st, ev: &DiffEvent, cx| {
                if let DiffEvent::SelectionEnded(r) | DiffEvent::SelectionChanged(Some(r)) = ev {
                    let side = |s: DiffSide| if s == DiffSide::Original { patch::Side::Old } else { patch::Side::New };
                    let sel = patch::Sel { side: side(r.side()), start: r.start(), end_side: side(r.end_side()), end: r.end() };
                    for t in this.tabs.iter_mut() {
                        if let Some(d) = t.diff.as_mut() { if d.state == st { d.sel = Some(sel); d.msg = format!("Selected lines {}..{}", r.start(), r.end()); } }
                    }
                    cx.notify();
                }
            }),
        ];
        let mut d = DiffTab { repo: repo.clone(), path: path.clone(), kind, state, fp: None, sel: None, split: true, notice: None, msg: String::new(), last: None, confirm: None, merge: None, commit: None, _subs: subs };
        if kind == Kind::Conflict {
            match crate::merge::MergeState::load(&repo, &path) { Ok(m) => d.merge = Some(m), Err(e) => d.notice = Some(e) }
        } else { d.notice = Some("Loading...".into()); Self::spawn_load(repo.clone(), path.clone(), kind, None, cx); }
        let suffix = match kind { Kind::Staged => "Staged", Kind::Unstaged => "Changes", Kind::Untracked => "New", Kind::Conflict => "Conflict" };
        let full = repo.join(&path);
        let id = { self.tab_seq += 1; self.tab_seq };
        self.tabs.push(Tab {
            id,
            name: format!("{} ({suffix})", name_of(&PathBuf::from(&path))), path: full.clone(), buf: Buf::Err(String::new()), scroll: UniformListScrollHandle::new(), hscroll: 0.0,
            max_w: Rc::new(Cell::new(0.0)), sel: Sel::default(), goal: None, hint: None, hl: Rc::new(std::cell::RefCell::new(hl::Hl::new(&full))), diff: Some(d), blame: Default::default(), x: Default::default(),
        });
        self.activate(self.tabs.len() - 1, cx);
    }

    /// Read-only diff tab of `git show <hash> -- <file>` (opened from the blame card / gutter / Git tab history).
    pub fn open_commit_diff(&mut self, hash: String, file: String, summary: String, cx: &mut Context<Self>) {
        let short = git::short(&hash).to_string();
        let msg = if summary.is_empty() { format!("Commit {short}") } else { format!("Commit {short}: {summary}") };
        self.open_ref_diff(hash, file, short, msg, cx);
    }

    /// Read-only diff tab of one file at `tag` (a commit hash, or `<base>...<tip>` for a branch compare); `suffix` goes in the tab name.
    pub fn open_ref_diff(&mut self, tag: String, file: String, suffix: String, msg: String, cx: &mut Context<Self>) {
        let Some(repo) = self.git_root.clone() else { return };
        if self.git_trust != Some(true) { return; }
        if let Some(i) = self.tabs.iter().position(|t| t.diff.as_ref().is_some_and(|d| d.commit.as_deref() == Some(tag.as_str()) && d.path == file)) { self.activate(i, cx); return; }
        let state = new_state(&repo.join(&file), self.diff_full, cx);
        let subs = vec![cx.observe(&state, |_, _, cx| cx.notify())];
        let d = DiffTab { repo: repo.clone(), path: file.clone(), kind: Kind::Conflict, state, fp: None, sel: None, split: true, notice: Some("Loading...".into()), msg, last: None, confirm: None, merge: None, commit: Some(tag.clone()), _subs: subs };
        Self::spawn_load(repo.clone(), file.clone(), Kind::Conflict, Some(tag), cx);
        let full = repo.join(&file);
        let id = { self.tab_seq += 1; self.tab_seq };
        self.tabs.push(Tab {
            id,
            name: format!("{} ({suffix})", name_of(&PathBuf::from(&file))), path: full.clone(), buf: Buf::Err(String::new()), scroll: UniformListScrollHandle::new(), hscroll: 0.0,
            max_w: Rc::new(Cell::new(0.0)), sel: Sel::default(), goal: None, hint: None, hl: Rc::new(std::cell::RefCell::new(hl::Hl::new(&full))), diff: Some(d), blame: Default::default(), x: Default::default(),
        });
        self.activate(self.tabs.len() - 1, cx);
    }

    pub fn set_diff_mode(&mut self, i: usize, split: bool, cx: &mut Context<Self>) {
        let Some(d) = self.tabs.get_mut(i).and_then(|t| t.diff.as_mut()) else { return };
        d.split = split;
        let m = if split { DiffMode::Split } else { DiffMode::Unified };
        d.state.update(cx, |s, cx| s.set_mode(m, cx));
        cx.notify();
    }

    /// Whole file or changes only, for every diff tab (a saved preference).
    pub fn set_diff_full(&mut self, full: bool, cx: &mut Context<Self>) {
        self.diff_full = full;
        for t in &self.tabs {
            if let Some(d) = t.diff.as_ref() {
                d.state.update(cx, |s, cx| {
                    s.set_context_lines(context_for(full), cx);
                    // start at the top of the file (the kept scroll anchor can leave the first rows under the file header)
                    if let Some(f) = s.files().first().map(|f| f.path().to_string()) { s.scroll_to_file(&f, cx); }
                });
            }
        }
        self.save_settings();
        cx.notify();
    }

    pub fn diff_sel_action(&mut self, i: usize, action: Action, cx: &mut Context<Self>) {
        let Some(d) = self.tabs.get_mut(i).and_then(|t| t.diff.as_mut()) else { return };
        d.confirm = None;
        let Some(sel) = d.sel else { d.msg = "Select lines first: click line numbers (shift-click or drag for a range)".into(); cx.notify(); return };
        // refuse when the file (or the diff) changed since it was displayed, e.g. an in-app save
        let fresh = git::content(&d.repo, &d.path, d.kind);
        if d.last.as_ref() != Some(&fresh) {
            apply_content(d, fresh, cx);
            d.msg = "The file changed since this diff was loaded. Review the updated diff and select again.".into();
            cx.notify();
            return;
        }
        if d.kind == Kind::Untracked {
            // intent-to-add turns the file into a regular all-added unstaged diff that can be split
            if let Err(e) = git::run(&d.repo, &["add", "-N", "--", &d.path]) { d.msg = format!("Failed: {e}"); cx.notify(); return; }
            d.kind = Kind::Unstaged;
            d.last = None;
            load_diff(d, cx);
        }
        let Some(fp) = d.fp.clone() else { d.msg = "No patch for this file".into(); cx.notify(); return };
        d.msg = match patch::apply(&d.repo, &fp, sel, action) {
            Ok(()) => match action { Action::Stage => "Selection staged", Action::Unstage => "Selection unstaged", Action::Restore => "Selection rejected" }.into(),
            Err(e) => format!("{action:?} failed: {e}"),
        };
        d.sel = None;
        let key = (d.path.clone(), d.kind);
        self.sel_change = Some(key);
        self.refresh_git(cx);
    }

    pub fn diff_file_op(&mut self, i: usize, op: FileOp, cx: &mut Context<Self>) {
        let Some(d) = self.tabs.get_mut(i).and_then(|t| t.diff.as_mut()) else { return };
        let (repo, path, kind) = (d.repo.clone(), d.path.clone(), d.kind);
        d.confirm = None;
        let r = match op {
            FileOp::StageAll => git::run(&repo, &["add", "--", &path]),
            FileOp::UnstageAll => git::run(&repo, &["reset", "-q", "--", &path]),
            FileOp::Discard if kind == Kind::Untracked => std::fs::remove_file(repo.join(&path)).map_err(|e| e.to_string()),
            FileOp::Discard => git::run(&repo, &["checkout", "--", &path]),
        };
        match r {
            Ok(()) => { self.close_tab(i, cx); }
            Err(e) => d.msg = format!("Failed: {e}"),
        }
        self.refresh_git(cx);
    }

    pub fn group_op(&mut self, kind: Kind, cx: &mut Context<Self>) {
        let Some(repo) = self.git_root.clone() else { return };
        if self.git_trust != Some(true) { return; }
        let paths: Vec<&str> = self.changes.iter().filter(|c| c.kind == kind).map(|c| c.path.as_str()).collect();
        if paths.is_empty() { return; }
        let args: &[&str] = match kind { Kind::Staged => &["reset", "-q"], _ => &["add"] };
        self.git_op_err = patch::git_paths(&repo, args, &paths).err();
        self.refresh_git(cx);
    }

    // ---------------- views ----------------
    pub fn changes_view(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        if self.git_trust == Some(false) {
            return div().child(div().id("git-untrusted").px_3().text_sm().text_color(p.fg_dim).cursor_pointer().child("Git is off for this folder (not trusted). Click to trust it.").tooltip(crate::tip("Nib does not run git here until you trust this folder; click to allow git (status, diffs, blame)"))
                .on_click(cx.listener(|this, _, _, cx| { this.git_trust = Some(true); this.refresh_git(cx); cx.notify(); })));
        }
        if self.changes.is_empty() {
            let msg = self.git_err.clone().unwrap_or_else(|| if self.git_busy { "Loading…".into() } else { "No changes".into() });
            if self.git_err.is_some() && nib_web::gitbin::find().is_none() {
                return div().child(div().id("git-missing").px_3().text_sm().text_color(p.fg_dim).cursor_pointer().child(msg).tooltip(crate::tip("Git was not found; click to download or install it"))
                    .on_click(cx.listener(|this, _, _, cx| { this.dialog = Some(crate::Dialog::GetGit); cx.notify(); })));
            }
            return div().px_3().text_sm().text_color(p.fg_dim).child(msg);
        }
        let dark = self.mode.is_dark();
        let list = uniform_list("changes", self.crows.len(), cx.processor(move |this: &mut Nib, range: std::ops::Range<usize>, _w, cx| {
            let coll = this.ch_coll;
            range.filter_map(|ix| {
                match *this.crows.get(ix)? {
                    CRow::Head(kind, n) => {
                        let act = match kind { Kind::Staged => Some("Unstage all"), Kind::Unstaged | Kind::Untracked => Some("Stage all"), Kind::Conflict => None };
                        let open = coll & (1 << kind.order()) == 0;
                        Some(h_flex().id(("ch-h", ix)).w_full().h(px(26.)).mx_1().pl_1().pr_2().gap_1().items_center().rounded(px(theme::CTRL)).text_xs().text_color(p.fg_dim).cursor_pointer()
                            .hover(|d| d.bg(p.hover))
                            .tooltip(crate::tip(if open { "Collapse this group of files" } else { "Expand this group of files" })).on_click(cx.listener(move |this, _, _, cx| { this.ch_coll ^= 1 << kind.order(); this.rebuild_crows(); cx.notify(); }))
                            .child(crate::chev(open, p.fg_dim))
                            .child(div().flex_1().child(kind.title().to_uppercase()))
                            .when_some(act, |d, a| d.child(div().id(("ch-ha", ix)).px_2().h(px(20.)).flex().items_center().rounded(px(theme::CTRL - 1.0)).cursor_pointer()
                                .hover(|d| d.bg(p.border).text_color(p.fg)).child(a)
                                .tooltip(crate::tip(if kind == Kind::Staged { "Unstage every file in this group (git reset)" } else { "Stage every file in this group (git add)" })).on_click(cx.listener(move |this, _, _, cx| { this.group_op(kind, cx); cx.stop_propagation(); }))))
                            .child(div().id(("ch-hn", ix)).tooltip(crate::tip("Number of files in this group")).min_w(px(18.)).h(px(16.)).px_1().flex().items_center().justify_center().rounded_full().bg(p.border).text_color(p.fg).child(n.to_string()))
                            .into_any_element())
                    }
                    CRow::Item(ci) => {
                        let c = this.changes.get(ci)?.clone();
                        let sel = this.sel_change.as_ref().is_some_and(|(p2, k)| *p2 == c.path && *k == c.kind);
                        let (dir, file) = match c.path.rsplit_once('/') { Some((d, f)) => (d.to_string(), f.to_string()), None => (String::new(), c.path.clone()) };
                        let col = rgb(git::color(c.code, dark));
                        let g = SharedString::from(format!("chg{ix}"));
                        let kind = c.kind;
                        let (p1, p2, p3, p4) = (c.path.clone(), c.path.clone(), c.path.clone(), c.path.clone());
                        let code = c.code;
                        let abtn = move |id: &'static str, icon: &'static str| div().id((id, ix)).w(px(20.)).h(px(20.)).flex().flex_none().items_center().justify_center().rounded(px(4.)).cursor_pointer()
                            .hover(|d| d.bg(p.border)).child(svg().path(icon).size(px(14.)).text_color(p.fg));
                        Some(h_flex().id(("ch", ix)).group(g.clone()).w_full().h(px(24.)).mx_1().pl_2().pr_1().gap_2().items_center().rounded(px(theme::CTRL)).text_sm().text_color(p.fg).cursor_pointer()
                            .when(sel, |d| d.bg(p.selection)).when(!sel, |d| d.hover(|d| d.bg(p.hover)))
                            .tooltip(crate::tip(format!("{} ({}) - click to open its diff, right-click for more", c.path, kind.title()))).on_click(cx.listener(move |this, _, _, cx| this.open_diff(ci, cx)))
                            .on_mouse_down(MouseButton::Right, cx.listener(move |this, ev: &MouseDownEvent, _, cx| { this.open_change_menu(ev.position, p4.clone(), kind, code, cx); cx.stop_propagation(); }))
                            .child(crate::icon_img(fileicons::file_id(&file)))
                            .child(div().flex_none().max_w(px(180.)).truncate().text_color(col).when(c.code == 'D', |d| d.line_through()).child(file))
                            .child(div().flex_1().min_w_0().truncate().text_xs().text_color(p.fg_dim).child(dir))
                            .child(h_flex().gap(px(2.)).flex_none().invisible().group_hover(g, |d| d.visible())
                                .when(c.code != 'D', |d| d.child(abtn("ch-o", "icons/external-link.svg").tooltip(crate::tip("Open this file in an editor tab")).on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(r) = this.git_root.clone() { this.open_file(r.join(&p1), cx); }
                                    cx.stop_propagation();
                                }))))
                                .when(kind != Kind::Staged && kind != Kind::Conflict, |d| d.child(abtn("ch-d", "icons/undo-2.svg").tooltip(crate::tip("Discard the changes in this file; asks to confirm, cannot be undone")).on_click(cx.listener(move |this, _, _, cx| {
                                    this.dialog = Some(Dialog::Discard(p2.clone(), kind)); cx.stop_propagation(); cx.notify();
                                }))))
                                .child(abtn("ch-s", if kind == Kind::Staged { "icons/minus.svg" } else { "icons/plus.svg" }).tooltip(crate::tip(if kind == Kind::Staged { "Unstage this file (git reset)" } else { "Stage this file (git add)" })).on_click(cx.listener(move |this, _, _, cx| {
                                    this.file_op(&p3, kind, cx); cx.stop_propagation();
                                }))))
                            .child(div().id(("ch-c", ix)).tooltip(crate::tip(crate::git_code_tip(c.code, false))).w(px(16.)).flex_none().text_xs().text_center().text_color(col).child(c.code.to_string()))
                            .into_any_element())
                    }
                }
            }).collect::<Vec<_>>()
        })).size_full().track_scroll(&self.changes_scroll);
        let err = self.git_op_err.clone().map(|e| div().px_3().py_1().text_xs().text_color(p.warn).child(e));
        v_flex().size_full().children(err).child(div().relative().flex_1().min_h_0().child(list).child(Scrollbar::vertical(&self.changes_scroll)))
    }

    /// Re-colour every diff tab after a theme switch (highlight styles are prepared once per theme).
    pub(crate) fn refresh_diff_syntax(&mut self, cx: &mut Context<Self>) {
        for t in &self.tabs {
            if let Some(d) = t.diff.as_ref() { let f = syntax_for(&t.path); d.state.update(cx, |s, cx| s.set_syntax_highlighter(f, cx)); }
        }
    }

    pub fn diff_view(&self, i: usize, p: Palette, cx: &mut Context<Self>) -> Div {
        let Some(d) = self.tabs.get(i).and_then(|t| t.diff.as_ref()) else { return div() };
        if d.merge.is_some() { return self.merge_view(i, p, cx); }
        let btn = move |id: &'static str, label: &str, primary: bool| {
            div().id(id).h(px(26.)).px_3().flex().flex_none().items_center().rounded(px(theme::CTRL)).text_xs().cursor_pointer().border_1()
                .border_color(if primary { p.accent } else { p.border })
                .when(primary, |d| d.bg(p.accent).text_color(rgb(0xffffff)))
                .when(!primary, |d| d.text_color(p.fg).hover(|d| d.bg(p.hover)))
                .child(label.to_string())
        };
        let seg = move |id: &'static str, label: &str, on: bool| {
            div().id(id).h(px(22.)).px_3().flex().items_center().rounded(px(theme::CTRL - 1.0)).text_xs().cursor_pointer()
                .text_color(if on { p.fg } else { p.fg_dim }).when(on, |d| d.bg(p.hover)).child(label.to_string())
        };
        let kind = d.kind;
        let mut bar = h_flex().flex_none().flex_wrap().gap_2().p_2().items_center().border_b_1().border_color(p.border)
            .child(h_flex().p(px(2.)).gap(px(2.)).rounded(px(theme::CTRL)).bg(p.editor).border_1().border_color(p.border)
                .child(seg("d-split", "Split", d.split).tooltip(crate::tip("Show old and new text side by side")).on_click(cx.listener(move |this, _, _, cx| this.set_diff_mode(i, true, cx))))
                .child(seg("d-uni", "Unified", !d.split).tooltip(crate::tip("Show old and new text in one column with +/- lines")).on_click(cx.listener(move |this, _, _, cx| this.set_diff_mode(i, false, cx)))))
            .child(h_flex().p(px(2.)).gap(px(2.)).rounded(px(theme::CTRL)).bg(p.editor).border_1().border_color(p.border)
                .child(seg("d-chg", "Changes", !self.diff_full).tooltip(crate::tip("Show only the changed hunks with a little context")).on_click(cx.listener(|this, _, _, cx| this.set_diff_full(false, cx))))
                .child(seg("d-full", "Full file", self.diff_full).tooltip(crate::tip("Show the whole file with the changes marked")).on_click(cx.listener(|this, _, _, cx| this.set_diff_full(true, cx)))));
        if d.notice.is_none() {
            if matches!(kind, Kind::Unstaged | Kind::Untracked) {
                bar = bar.child(btn("d-stage", "Stage selection", true).tooltip(crate::tip("Stage only the selected lines (click line numbers, shift-click or drag for a range)")).on_click(cx.listener(move |this, _, _, cx| this.diff_sel_action(i, Action::Stage, cx))))
                    .child(btn("d-reject", "Reject selection", false).tooltip(crate::tip("Remove the selected changed lines from the working file; asks to confirm, cannot be undone")).on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(d) = this.tabs.get_mut(i).and_then(|t| t.diff.as_mut()) { if d.sel.is_none() { d.msg = "Select lines first: click line numbers (shift-click or drag for a range)".into(); } else { d.confirm = Some(Confirm::Reject); } }
                        cx.notify();
                    })));
            }
            if kind == Kind::Staged {
                bar = bar.child(btn("d-unstage", "Unstage selection", true).tooltip(crate::tip("Move only the selected lines back out of the staged changes")).on_click(cx.listener(move |this, _, _, cx| this.diff_sel_action(i, Action::Unstage, cx))));
            }
        }
        bar = bar.child(div().id("d-msg").tooltip(crate::tip(d.msg.clone())).flex_1().min_w_0().truncate().text_xs().text_color(p.fg_dim).child(d.msg.clone()));
        if matches!(kind, Kind::Unstaged | Kind::Untracked) {
            bar = bar.child(btn("d-stage-all", "Stage all", false).tooltip(crate::tip("Stage every change in this file (git add)")).on_click(cx.listener(move |this, _, _, cx| this.diff_file_op(i, FileOp::StageAll, cx))));
        }
        if kind == Kind::Staged {
            bar = bar.child(btn("d-unstage-all", "Unstage all", false).tooltip(crate::tip("Unstage every change in this file (git reset)")).on_click(cx.listener(move |this, _, _, cx| this.diff_file_op(i, FileOp::UnstageAll, cx))));
        }
        if matches!(kind, Kind::Unstaged | Kind::Untracked) {
            bar = bar.child(btn("d-discard", "Discard file", false).tooltip(crate::tip("Throw away all unstaged changes in this file (deletes it if untracked); asks to confirm")).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(d) = this.tabs.get_mut(i).and_then(|t| t.diff.as_mut()) { d.confirm = Some(Confirm::Discard); }
                cx.notify();
            })));
        }
        let body: AnyElement = match &d.notice {
            Some(n) => div().size_full().flex().items_center().justify_center().text_sm().text_color(p.fg_dim).child(n.clone()).into_any_element(),
            None => Diff::new(&d.state).line_number(true).into_any_element(),
        };
        v_flex().relative().flex_1().min_h_0().child(bar).child(div().flex_1().min_h_0().child(body))
    }

    /// Reject/discard confirmation for the active diff tab, as a full-window modal (rendered by the root).
    pub fn diff_confirm(&self, p: Palette, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let i = self.active;
        let d = self.tabs.get(i)?.diff.as_ref()?;
        let id = self.tabs[i].id;
        let kind = d.kind;
        d.confirm.map(|c| {
            let (title, sub, ok) = match c {
                Confirm::Reject => ("Reject the selected lines?".to_string(), "The selected changes are removed from the working file. This cannot be undone.", "Reject"),
                Confirm::Discard => (format!("Discard all changes in {}?", d.path), if kind == Kind::Untracked { "The untracked file will be deleted. This cannot be undone." } else { "Unstaged changes in this file are lost. This cannot be undone." }, "Discard"),
            };
            crate::modal("diff-confirm", 400., p, |cd| cd
                    .child(div().text_sm().text_color(p.fg).child(title))
                    .child(div().text_xs().text_color(p.fg_dim).child(sub))
                    .child(h_flex().gap_2().justify_end()
                        .child(small_btn("dc-cancel", "Cancel", false, p).tooltip(crate::tip("Close this dialog and change nothing")).px_3().on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(d) = this.tab_ix(id).and_then(|i| this.tabs.get_mut(i)).and_then(|t| t.diff.as_mut()) { d.confirm = None; }
                            cx.notify();
                        })))
                        .child(small_btn("dc-ok", ok, true, p).tooltip(crate::tip(if matches!(c, Confirm::Reject) { "Remove the selected lines from the working file; cannot be undone" } else { "Discard all unstaged changes in this file; cannot be undone" })).px_3().on_click(cx.listener(move |this, _, _, cx| match c {
                            Confirm::Reject => if let Some(i) = this.tab_ix(id) { this.diff_sel_action(i, Action::Restore, cx) },
                            Confirm::Discard => if let Some(i) = this.tab_ix(id) { this.diff_file_op(i, FileOp::Discard, cx) },
                        })))))
        })
    }
}

#[cfg(test)]
mod deco_tests {
    use super::{build_deco, Change, Kind};
    fn ch(path: &str, code: char) -> Change { Change { path: path.into(), code, kind: Kind::Unstaged } }
    #[test]
    fn strongest_wins_and_walks_ancestors() {
        let (d, o) = build_deco(&[ch("a/b/c.rs", 'U'), ch("a/b/d.rs", 'M'), ch("a/e.rs", 'D'), ch("a/b/c.rs", 'A'), ch("top.rs", '!')]);
        assert_eq!(d["a/b/c.rs"], 'A');
        assert_eq!((o["a"], o["a/b"]), ('M', 'M'));
        assert!(!o.contains_key("top.rs") && d["top.rs"] == '!');
    }
}
