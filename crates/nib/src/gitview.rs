//! Git sidebar tab: branch picker (viewing only, never checks out), working-tree Changes (review.rs),
//! History of the viewed ref (100 per page, commit -> files -> diff tab) and Compare: the viewed branch against the current one,
//! or any two commits / a commit and the working tree, picked from a commit's right-click menu.
//! Every git call runs on a background task through the shared git helper; refs are resolved to full hashes first.
use super::*;
use crate::git::{self, Branch, Commit};

const ROW_H: f32 = 40.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum GRow { Msg(usize), PickHead(usize), Pick(usize), CmpHead, CmpGrp(usize), CmpFile(usize, usize), HistHead, Commit(usize), File(usize), More }

/// One side of a compare: a commit (full hash) or the working tree (None), with the short name shown for it
/// (branch name, 7-char hash) and, for a commit, its subject (shown in tooltips only).
#[derive(Clone, PartialEq, Debug)]
pub struct Side { pub hash: Option<String>, pub label: String, pub sub: String }

/// One list of the compare: what `head` changed against `base` (`fork`: since their common ancestor).
#[derive(Clone, Debug)]
pub struct CmpGroup {
    pub title: String,
    pub tip: String,
    pub base: String,
    pub head: Option<String>,
    pub fork: bool,
    pub commits: Option<usize>,
    pub files: Vec<(char, String)>,
}

impl Side {
    pub fn work() -> Side { Side { hash: None, label: "Working tree".into(), sub: String::new() } }
    pub fn commit(c: &Commit) -> Side { Side { hash: Some(c.hash.clone()), label: git::short(&c.hash).to_string(), sub: c.subject.clone() } }
    /// A branch tip (or HEAD) shown by name.
    pub fn at(hash: &str, label: String) -> Side { Side { hash: Some(hash.to_string()), label, sub: String::new() } }
    /// Name plus commit subject, for tooltips.
    pub fn desc(&self) -> String { if self.sub.is_empty() { self.label.clone() } else { format!("{} \"{}\"", self.label, self.sub) } }
}

#[derive(Default)]
pub struct GitView {
    pub branches: Vec<Branch>,
    /// Checked-out branch (None when detached).
    pub current: Option<String>,
    /// HEAD commit (None in a repository without commits).
    pub head: Option<String>,
    /// Full ref being viewed; None = the current branch / HEAD.
    pub viewed: Option<String>,
    pub viewed_hash: Option<String>,
    pub picker: bool,
    /// Branch list: section titles (LOCAL, then one per remote), the filter typed above it and whether that field has the keyboard.
    pub pick_heads: Vec<String>,
    /// Per branch index: the remote copies of a local branch, as (remote, full ref), for its chips.
    pub pick_twins: Vec<Vec<(String, String)>>,
    pub pick_filter: crate::input::LineInput,
    pub pick_focus: bool,
    pub commits: Vec<Commit>,
    pub more: bool,
    pub log_busy: bool,
    pub msgs: Vec<String>,
    pub open: Option<usize>,
    pub files: Vec<(char, String)>,
    pub files_busy: bool,
    pub cmp_busy: bool,
    /// The two sides the lists below were made for.
    pub cmp_key: Option<(Side, Side)>,
    pub cmp_coll: bool,
    /// A compare chosen from a commit's menu (shown instead of the automatic viewed-branch compare).
    pub cmp_manual: Option<(Side, Side)>,
    /// "Only on <b>", "Only on <a>" (or one "All differences" list when the two share no history / against the working tree).
    pub cmp_groups: Vec<CmpGroup>,
    /// Folded groups (bit per group index).
    pub cmp_gcoll: u32,
    pub cmp_note: Option<String>,
    /// Commit remembered by "Select for Compare".
    pub cmp_pick: Option<Side>,
    pub rows: Vec<GRow>,
    pub scroll: UniformListScrollHandle,
    ref_gen: u64,
    /// A refs reload is running / another was asked while it ran (coalesced: at most one runs, one more follows).
    ref_busy: bool,
    ref_again: bool,
    log_gen: u64,
    file_gen: u64,
    cmp_gen: u64,
    log_err: Option<String>,
    files_err: Option<String>,
    cmp_err: Option<String>,
}

impl GitView {
    pub fn is_current(&self) -> bool {
        match &self.viewed { None => true, Some(v) => self.current.as_ref().is_some_and(|c| *v == format!("refs/heads/{c}")) }
    }
    pub fn base_label(&self) -> String { self.current.clone().unwrap_or_else(|| "HEAD".into()) }
    /// The two sides the Compare list is about: the menu's choice, else the viewed branch against the current one.
    pub fn cmp_pair(&self) -> Option<(Side, Side)> {
        if let Some(m) = &self.cmp_manual { return Some(m.clone()); }
        match (self.is_current(), &self.head, &self.viewed_hash) {
            (false, Some(h), Some(v)) => Some((Side::at(h, self.base_label()), Side::at(v, self.viewed_label()))),
            _ => None,
        }
    }
    pub fn viewed_label(&self) -> String {
        match &self.viewed {
            Some(v) => self.branches.iter().find(|b| b.full == *v).map(|b| b.name.clone()).unwrap_or_else(|| v.clone()),
            None => match (&self.current, &self.head) {
                (Some(c), _) => c.clone(),
                (None, Some(h)) => format!("HEAD detached at {}", git::short(h)),
                (None, None) => "No commits yet".into(),
            },
        }
    }

    fn msg(&mut self, t: impl Into<String>) -> GRow { self.msgs.push(t.into()); GRow::Msg(self.msgs.len() - 1) }

    pub fn rebuild(&mut self) {
        self.msgs.clear();
        let mut rows = vec![];
        if self.picker {
            // LOCAL (checked-out branch first), then one section per remote. A remote branch with a local twin
            // (origin/master next to master) is reached from the chip on the local row, unless a filter is typed.
            self.pick_heads.clear();
            let q = self.pick_filter.text.trim().to_lowercase();
            let hit = |b: &Branch| q.is_empty() || b.name.to_lowercase().contains(&q);
            let mut locals: Vec<usize> = self.branches.iter().enumerate().filter(|(_, b)| !b.remote && hit(b)).map(|(i, _)| i).collect();
            locals.sort_by_key(|&i| Some(&self.branches[i].name) != self.current.as_ref());
            if !locals.is_empty() { self.pick_heads.push("LOCAL".into()); rows.push(GRow::PickHead(0)); rows.extend(locals.into_iter().map(GRow::Pick)); }
            let local_ix: std::collections::HashMap<&str, usize> = self.branches.iter().enumerate().filter(|(_, b)| !b.remote).map(|(i, b)| (b.name.as_str(), i)).collect();
            let mut twins = vec![vec![]; self.branches.len()];
            let mut remotes: Vec<&str> = vec![];
            for b in self.branches.iter().filter(|b| b.remote) {
                let (r, rest) = remote_of(&b.name);
                if !remotes.contains(&r) { remotes.push(r); }
                if let Some(&l) = local_ix.get(rest) { twins[l].push((r.to_string(), b.full.clone())); }
            }
            for r in remotes {
                let v: Vec<usize> = self.branches.iter().enumerate()
                    .filter(|(_, b)| b.remote && remote_of(&b.name).0 == r && hit(b) && (!q.is_empty() || !local_ix.contains_key(remote_of(&b.name).1)))
                    .map(|(i, _)| i).collect();
                if v.is_empty() { continue; }
                rows.push(GRow::PickHead(self.pick_heads.len()));
                self.pick_heads.push(r.to_uppercase());
                rows.extend(v.into_iter().map(GRow::Pick));
            }
            self.pick_twins = twins;
            if rows.is_empty() { let m = if q.is_empty() { "No branches" } else { "No branch matches" }; rows.push(self.msg(m)); }
            self.rows = rows;
            return;
        }
        if self.cmp_pair().is_some() {
            rows.push(GRow::CmpHead);
            if !self.cmp_coll {
                if let Some(e) = self.cmp_err.clone() { rows.push(self.msg(e)); }
                else if self.cmp_busy { rows.push(self.msg("Loading…")); }
                else {
                    if let Some(n) = self.cmp_note.clone() { rows.push(self.msg(n)); }
                    for (g, grp) in self.cmp_groups.iter().enumerate() {
                        rows.push(GRow::CmpGrp(g));
                        if self.cmp_gcoll & (1 << g) == 0 { rows.extend((0..grp.files.len()).map(|j| GRow::CmpFile(g, j))); }
                    }
                }
            }
        }
        rows.push(GRow::HistHead);
        if let Some(e) = self.log_err.clone() { rows.push(self.msg(e)); }
        else if self.commits.is_empty() {
            let t = if self.log_busy { "Loading…" } else if self.viewed_hash.is_none() && self.viewed.is_none() { "No commits yet" } else { "No commits" };
            rows.push(self.msg(t));
        }
        for i in 0..self.commits.len() {
            rows.push(GRow::Commit(i));
            if self.open == Some(i) {
                if let Some(e) = self.files_err.clone() { rows.push(self.msg(e)); }
                else if self.files_busy { rows.push(self.msg("Loading…")); }
                else if self.files.is_empty() { rows.push(self.msg("No file changes")); }
                else { rows.extend((0..self.files.len()).map(GRow::File)); }
            }
        }
        if self.more || (self.log_busy && !self.commits.is_empty()) { rows.push(GRow::More); }
        self.rows = rows;
    }

    fn reset_view(&mut self) {
        self.commits.clear(); self.more = false; self.open = None; self.files.clear(); self.files_busy = false; self.files_err = None;
        self.log_err = None; self.log_busy = false; self.log_gen += 1; self.file_gen += 1;
        self.cmp_groups.clear(); self.cmp_note = None; self.cmp_key = None; self.cmp_busy = false; self.cmp_err = None; self.cmp_gen += 1;
    }
}

/// Small square icon button (close, back) with a tooltip.
fn icon_btn(id: impl Into<ElementId>, path: &'static str, tip: &'static str, p: Palette) -> Stateful<Div> {
    div().id(id).flex_none().w(px(22.)).h(px(22.)).flex().items_center().justify_center()
        .rounded(px(theme::CTRL)).cursor_pointer().hover(|d| d.bg(p.border)).tooltip(crate::tip(tip)).child(svg().path(path).size(px(13.)).text_color(p.fg_dim))
}

/// "origin/feat/x" -> ("origin", "feat/x").
fn remote_of(name: &str) -> (&str, &str) { name.split_once('/').unwrap_or(("", name)) }


impl Nib {
    /// Re-read branches and the viewed ref (off the UI thread); reloads history / compare when the target moved.
    pub fn gv_reload(&mut self, cx: &mut Context<Self>) {
        if self.gv.ref_busy { self.gv.ref_again = true; return; }
        self.gv_reload_now(cx);
    }

    /// Start a reload even when one is running (its result is dropped): used after the viewed ref changed.
    fn gv_reload_now(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.git_root.clone() else { return };
        if self.git_trust != Some(true) { return; }
        let viewed = self.gv.viewed.clone();
        self.gv.ref_gen += 1;
        self.gv.ref_busy = true;
        self.gv.ref_again = false;
        let g = self.gv.ref_gen;
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move {
                let info = git::ref_info(&repo)?;
                let vh = git::resolve_ref(&repo, viewed.as_deref().unwrap_or("HEAD")).ok();
                Ok::<_, String>((info, vh))
            }).await;
            this.update(cx, |t, cx| {
                if t.gv.ref_gen == g { t.gv.ref_busy = false; }
                t.gv_apply_refs(g, r, cx);
                if t.gv.ref_again && !t.gv.ref_busy { t.gv.ref_again = false; t.gv_reload(cx); }
            }).ok();
        }).detach();
    }

    fn gv_apply_refs(&mut self, g: u64, r: Result<(git::RefInfo, Option<String>), String>, cx: &mut Context<Self>) {
        if g != self.gv.ref_gen { return; }
        match r {
            Err(e) => { self.gv.log_err = Some(e); }
            Ok((info, vh)) => {
                let gv = &mut self.gv;
                gv.log_err = None;
                gv.branches = info.branches; gv.current = info.current; gv.head = info.head;
                if gv.viewed.as_ref().is_some_and(|v| !gv.branches.iter().any(|b| b.full == *v)) && vh.is_none() {
                    gv.viewed = None; gv.reset_view(); gv.viewed_hash = None;
                    self.gv_reload(cx);
                    return;
                }
                let moved = gv.viewed_hash != vh || (gv.commits.is_empty() && vh.is_some() && !gv.log_busy);
                if moved { gv.viewed_hash = vh.clone(); gv.reset_view(); }
                if vh.is_none() { gv.commits.clear(); }
                if moved && vh.is_some() { self.gv_load_log(cx); }
                self.gv_sync_compare(cx);
            }
        }
        self.gv.rebuild();
        cx.notify();
    }

    /// (Re)loads the Compare lists when the sides changed; `force` reloads anyway (the working tree moved).
    pub fn gv_sync_compare_force(&mut self, force: bool, cx: &mut Context<Self>) {
        let gv = &mut self.gv;
        let key = gv.cmp_pair();
        if key == gv.cmp_key && !force { return; }
        gv.cmp_key = key.clone(); gv.cmp_err = None; gv.cmp_gen += 1;
        if !force || key.is_none() { gv.cmp_groups.clear(); gv.cmp_note = None; gv.cmp_gcoll = 0; }
        let Some((a, b)) = key else { gv.cmp_busy = false; return };
        gv.cmp_busy = gv.cmp_groups.is_empty();
        let g = gv.cmp_gen;
        let Some(repo) = self.git_root.clone() else { return };
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { compare_job(&repo, &a, &b) }).await;
            this.update(cx, |t, cx| {
                if t.gv.cmp_gen != g { return; }
                t.gv.cmp_busy = false;
                match r {
                    Ok((v, note)) => {
                        // long lists start folded so History stays in reach (only on a fresh compare)
                        if t.gv.cmp_groups.is_empty() { t.gv.cmp_gcoll = v.iter().enumerate().filter(|(_, x)| x.files.len() > 12).fold(0, |m, (i, _)| m | (1 << i)); }
                        t.gv.cmp_groups = v; t.gv.cmp_note = note;
                    }
                    Err(e) => t.gv.cmp_err = Some(e),
                }
                t.gv.rebuild();
                cx.notify();
            }).ok();
        }).detach();
    }

    fn gv_sync_compare(&mut self, cx: &mut Context<Self>) {
        let wt = self.gv.cmp_pair().is_some_and(|(_, b)| b.hash.is_none());
        self.gv_sync_compare_force(wt, cx);
    }

    /// Show the compare of `a` (base) against `b` (target) in the Git tab.
    pub fn gv_compare(&mut self, a: Side, b: Side, cx: &mut Context<Self>) {
        self.gv.cmp_manual = Some((a, b));
        self.gv.cmp_coll = false;
        self.gv.picker = false;
        self.gv_sync_compare_force(true, cx);
        self.gv.rebuild();
        self.gv.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    /// Back to the automatic compare (viewed branch against the current one, or nothing).
    pub fn gv_compare_close(&mut self, cx: &mut Context<Self>) {
        self.gv.cmp_manual = None;
        self.gv_sync_compare_force(false, cx);
        self.gv.rebuild();
        cx.notify();
    }

    /// The current branch (HEAD) as a compare side.
    fn gv_head_side(&self) -> Option<Side> { self.gv.head.as_deref().map(|h| Side::at(h, self.gv.base_label())) }

    /// Right-click menu entries for a commit of the History list.
    pub(crate) fn gv_commit_menu_items(&self, c: &Side) -> Vec<(String, String, crate::treeops::TAct)> {
        use crate::treeops::TAct::*;
        let s = |l: String, h: String, a| (l, h, a);
        let mut v = vec![s("Show Files".into(), String::new(), GShow), s(String::new(), String::new(), Sep)];
        if self.gv.head.is_some() && self.gv.head != c.hash { v.push(s(format!("Compare with {}", self.gv.base_label()), "current".into(), GCmpHead)); }
        v.push(s("Compare with Working Tree".into(), String::new(), GCmpWork));
        v.push(s(String::new(), String::new(), Sep));
        v.push(s("Select for Compare".into(), String::new(), GCmpPick));
        if let Some(p) = self.gv.cmp_pick.as_ref().filter(|p| p.hash != c.hash) { v.push(s("Compare with Selected".into(), p.label.clone(), GCmpWithPick)); }
        v.extend([s(String::new(), String::new(), Sep), s("Copy Commit Hash".into(), String::new(), GCopyHash)]);
        v
    }

    pub(crate) fn gv_commit_act(&mut self, a: crate::treeops::TAct, c: Side, cx: &mut Context<Self>) {
        use crate::treeops::TAct::*;
        match a {
            GShow => if let Some(i) = self.gv.commits.iter().position(|x| Some(&x.hash) == c.hash.as_ref()) { if self.gv.open != Some(i) { self.gv_toggle_commit(i, cx); } },
            GCmpHead => if let Some(h) = self.gv_head_side() { self.gv_compare(c, h, cx); },
            GCmpWork => self.gv_compare(c, Side::work(), cx),
            GCmpPick => { self.gv.cmp_pick = Some(c); self.gv.rebuild(); }
            GCmpWithPick => if let Some(p) = self.gv.cmp_pick.take() { self.gv_compare(p, c, cx); },
            GCopyHash => if let Some(h) = c.hash { cx.write_to_clipboard(ClipboardItem::new_string(h)); },
            _ => {}
        }
        cx.notify();
    }

    pub fn open_commit_menu(&mut self, at: Point<Pixels>, i: usize, cx: &mut Context<Self>) {
        let Some(c) = self.gv.commits.get(i) else { return };
        let side = Side::commit(c);
        self.menu = None; self.col_menu = None; self.lang_menu = None;
        self.tmenu = Some(crate::treeops::TMenu { at, target: None, git: None, gc: Some(side) });
        cx.notify();
    }

    /// Loads the next page of the viewed ref's log (the first page when nothing is loaded yet).
    pub fn gv_load_log(&mut self, cx: &mut Context<Self>) {
        let (Some(repo), Some(hash)) = (self.git_root.clone(), self.gv.viewed_hash.clone()) else { return };
        if self.gv.log_busy { return; }
        self.gv.log_busy = true;
        self.gv.log_gen += 1;
        let (g, skip) = (self.gv.log_gen, self.gv.commits.len());
        self.gv.rebuild();
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { git::log_page(&repo, &hash, skip) }).await;
            this.update(cx, |t, cx| {
                if t.gv.log_gen != g { return; }
                t.gv.log_busy = false;
                match r {
                    Ok(v) => { t.gv.more = v.len() >= git::LOG_PAGE; t.gv.commits.extend(v); t.gv.log_err = None; }
                    Err(e) => { t.gv.more = false; t.gv.log_err = Some(e); }
                }
                t.gv.rebuild();
                cx.notify();
            }).ok();
        }).detach();
        cx.notify();
    }

    /// Open / close the branch list (the branch bar turns into its filter field while open).
    pub fn gv_toggle_picker(&mut self, cx: &mut Context<Self>) {
        let gv = &mut self.gv;
        gv.picker ^= true;
        gv.pick_filter = Default::default();
        gv.pick_focus = gv.picker;
        if gv.picker { self.find_active = false; self.tree_focus = false; }
        self.gv.rebuild();
        self.gv.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    /// Keys while the branch filter has the keyboard: Enter views the first match, Esc closes the list.
    pub fn gv_pick_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        match k.key.as_str() {
            "escape" => { self.gv_toggle_picker(cx); return; }
            "enter" => {
                let first = self.gv.rows.iter().find_map(|r| if let GRow::Pick(i) = r { self.gv.branches.get(*i).map(|b| b.full.clone()) } else { None });
                if let Some(f) = first { self.gv_pick(Some(f), cx); }
                return;
            }
            _ => { self.gv.pick_filter.handle(k, cx); }
        }
        self.gv.rebuild();
        cx.notify();
    }

    /// Choose which branch is viewed (None = current). Never checks anything out.
    pub fn gv_pick(&mut self, r: Option<String>, cx: &mut Context<Self>) {
        if r.as_deref().is_some_and(|s| !git::ref_ok(s)) { return; }
        // the checked-out branch is shown as "current" (None), so the bar has no way-back button for it
        let r = r.filter(|f| self.gv.current.as_ref().is_none_or(|c| *f != format!("refs/heads/{c}")));
        self.gv.viewed = r;
        self.gv.picker = false;
        self.gv.pick_focus = false;
        self.gv.pick_filter = Default::default();
        self.gv.viewed_hash = None;
        self.gv.reset_view();
        self.gv.rebuild();
        self.gv_reload_now(cx);
        cx.notify();
    }

    pub fn gv_toggle_commit(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(repo) = self.git_root.clone() else { return };
        let Some(hash) = self.gv.commits.get(i).map(|c| c.hash.clone()) else { return };
        self.gv.file_gen += 1;
        self.gv.files.clear(); self.gv.files_err = None;
        if self.gv.open == Some(i) { self.gv.open = None; self.gv.files_busy = false; self.gv.rebuild(); cx.notify(); return; }
        self.gv.open = Some(i);
        self.gv.files_busy = true;
        let g = self.gv.file_gen;
        self.gv.rebuild();
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { git::commit_files(&repo, &hash) }).await;
            this.update(cx, |t, cx| {
                if t.gv.file_gen != g { return; }
                t.gv.files_busy = false;
                match r { Ok(v) => t.gv.files = v, Err(e) => t.gv.files_err = Some(e) }
                t.gv.rebuild();
                cx.notify();
            }).ok();
        }).detach();
        cx.notify();
    }

    pub fn gv_open_commit_file(&mut self, j: usize, cx: &mut Context<Self>) {
        let Some(c) = self.gv.open.and_then(|i| self.gv.commits.get(i)).cloned() else { return };
        let Some((_, f)) = self.gv.files.get(j).cloned() else { return };
        self.open_commit_diff(c.hash, f, c.subject, cx);
    }

    pub fn gv_open_compare_file(&mut self, g: usize, j: usize, cx: &mut Context<Self>) {
        let Some(grp) = self.gv.cmp_groups.get(g).cloned() else { return };
        let Some((_, f)) = grp.files.get(j).cloned() else { return };
        let to = grp.head.as_deref().map_or("working tree", git::short);
        self.open_ref_diff(git::range_tag(&grp.base, grp.head.as_deref(), grp.fork), f, format!("{} → {to}", git::short(&grp.base)), grp.title.clone(), cx);
    }

    pub fn gv_toggle_group(&mut self, g: usize, cx: &mut Context<Self>) {
        if g < 32 { self.gv.cmp_gcoll ^= 1 << g; }
        self.gv.rebuild();
        cx.notify();
    }

    /// Script hooks: gpick (open/close the branch list), gpickf:<filter>, gbranch:<ref|name|empty = current>, ghist (reload), gmore, gcommit:<n>, gfile:<n>, gcompare:<group>,<n>, gcmpcoll,
    /// gcmp:<i>,<j|head|work> (compare commit i with commit j / HEAD / working tree), gcmpgrp:<g> (fold a list), gcmpclose, gcmenu:<i>.
    pub fn gv_hook(&mut self, name: &str, arg: &str, cx: &mut Context<Self>) -> Option<u64> {
        match name {
            "gpick" => { self.gv_toggle_picker(cx); }
            "gpickf" => { self.gv.pick_filter.set(arg); self.gv.pick_filter.deselect(); self.gv.rebuild(); cx.notify(); }
            "gbranch" => {
                let r = if arg.is_empty() { None } else { Some(self.gv.branches.iter().find(|b| b.name == arg || b.full == arg).map(|b| b.full.clone()).unwrap_or_else(|| arg.to_string())) };
                self.gv_pick(r, cx);
                return Some(1200);
            }
            "ghist" => { self.gv_reload_now(cx); return Some(900); }
            "gmore" => { self.gv_load_log(cx); return Some(900); }
            "gcommit" => { self.gv_toggle_commit(arg.parse().unwrap_or(0), cx); return Some(900); }
            "gfile" => { self.gv_open_commit_file(arg.parse().unwrap_or(0), cx); return Some(1200); }
            "gcompare" => {
                let (g, j) = arg.split_once(',').unwrap_or(("0", arg));
                self.gv_open_compare_file(g.parse().unwrap_or(0), j.parse().unwrap_or(0), cx);
                return Some(1200);
            }
            "gcmpgrp" => { self.gv_toggle_group(arg.parse().unwrap_or(0), cx); }
            "gcmpcoll" => { self.gv.cmp_coll ^= true; self.gv.rebuild(); cx.notify(); }
            "gcmp" => {
                let (i, j) = arg.split_once(',').unwrap_or((arg, "head"));
                let a = self.gv.commits.get(i.parse().unwrap_or(0)).map(Side::commit)?;
                let b = match j { "head" => self.gv_head_side()?, "work" => Side::work(), n => self.gv.commits.get(n.parse().unwrap_or(0)).map(Side::commit)? };
                self.gv_compare(a, b, cx);
                return Some(1200);
            }
            "gcmpclose" => { self.gv_compare_close(cx); return Some(900); }
            "gcmenu" => { self.open_commit_menu(point(px(80.), px(260.)), arg.parse().unwrap_or(0), cx); }
            _ => {}
        }
        None
    }

    pub fn gv_dump(&self) -> String {
        let g = &self.gv;
        format!("gitview viewed {:?} label {:?} current {:?} head {} cur {} picker {} branches {:?} commits {} more {} busy {} open {:?} files {:?} cmp {} {:?} rows {} err {:?}\n",
            g.viewed, g.viewed_label(), g.current, g.head.is_some(), g.is_current(), g.picker, g.branches.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(),
            g.commits.len(), g.more, g.log_busy, g.open, g.files, g.cmp_groups.len(), g.cmp_groups.iter().map(|x| (x.title.as_str(), x.commits, x.files.len())).collect::<Vec<_>>(), g.rows.len(), g.log_err)
            + &format!("gitcmp key {:?} note {:?} err {:?}\n", g.cmp_key, g.cmp_note, g.cmp_err)
    }

    pub fn git_tab_view(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        if self.git_trust == Some(false) || (self.git_err.is_some() && self.changes.is_empty()) { return self.changes_view(p, cx); }
        let gv = &self.gv;
        let (cur, picker) = (gv.is_current(), gv.picker);
        let dark = self.mode.is_dark();
        let label = gv.viewed_label();
        let bar = if picker {
            // the bar becomes the filter of the open branch list
            let focus = gv.pick_focus;
            h_flex().id("gv-branch").h(px(30.)).mx_1().gap_1().items_center().flex_none()
                .child(crate::input_box(&gv.pick_filter, focus, p, "Filter branches").id("gv-filter").tooltip(crate::tip("Type part of a branch name; Enter views the first match, Esc closes the list"))
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| { this.gv.pick_focus = true; this.find_active = false; this.tree_focus = false; cx.stop_propagation(); cx.notify(); })))
                .child(icon_btn("gv-pclose", "icons/close.svg", "Close the branch list", p).on_click(cx.listener(|this, _, _, cx| this.gv_toggle_picker(cx))))
        } else {
            h_flex().id("gv-branch").h(px(30.)).mx_1().px_2().gap_2().items_center().flex_none().rounded(px(theme::CTRL)).cursor_pointer().text_sm().text_color(p.fg)
                .hover(|d| d.bg(p.hover))
                .tooltip(crate::tip(if cur { "Branch shown below (checked out). Click to view another branch; viewing never checks anything out".to_string() } else { format!("Viewing {label}, not checked out. Click to view another branch") }))
                .on_click(cx.listener(|this, _, _, cx| this.gv_toggle_picker(cx)))
                .child(svg().path("nib/git-branch.svg").size(px(14.)).flex_none().text_color(if cur { p.fg_dim } else { p.accent }))
                .child(div().flex_1().min_w_0().truncate().child(label))
                .when(!cur, |d| d.child(icon_btn("gv-back", "icons/close.svg", "Back to the checked-out branch", p)
                    .on_click(cx.listener(|this, _, _, cx| { cx.stop_propagation(); this.gv_pick(None, cx); }))))
                .child(svg().path("icons/chevrons-up-down.svg").size(px(14.)).flex_none().text_color(p.fg_dim))
        };
        let hist = uniform_list("gview", gv.rows.len(), cx.processor(move |this: &mut Nib, range: std::ops::Range<usize>, _w, cx| {
            range.filter_map(|ix| this.gv_row(ix, p, dark, cx)).collect::<Vec<_>>()
        })).size_full().track_scroll(&gv.scroll);
        let hist = div().relative().flex_1().min_h_0().child(hist).child(Scrollbar::vertical(&gv.scroll));
        let head = |t: &'static str| h_flex().h(px(24.)).mx_1().pl_2().items_center().flex_none().text_xs().text_color(p.fg_dim).child(t);
        let changes = if cur && !picker {
            let n = self.changes.len();
            // As tall as its rows (headers 26 px, files 24 px), at most half the sidebar, so History always shows below.
            let list_h = self.crows.len() as f32 * 25.0 + 6.0 + if self.git_op_err.is_some() { 24.0 } else { 0.0 };
            Some(v_flex().flex_none().when(n > 0, |d| d.h(px(24.0 + list_h)).max_h(relative(0.5))).child(head("CHANGES"))
                .child(if n > 0 { div().flex_1().min_h_0().child(self.changes_view(p, cx)) } else { div().h(px(24.)).pl_3().text_sm().text_color(p.fg_dim).child("No changes") }))
        } else { None };
        v_flex().size_full().child(bar).children(changes).child(hist)
    }

    fn gv_row(&self, ix: usize, p: Palette, dark: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let gv = &self.gv;
        let row = |id: &'static str| h_flex().id((id, ix)).w_full().h(px(ROW_H)).mx_1().pl_2().pr_2().gap_2().items_center().rounded(px(theme::CTRL)).text_sm().text_color(p.fg);
        let head = |id: &'static str, t: String| h_flex().id((id, ix)).w_full().h(px(ROW_H)).mx_1().pl_2().pr_2().gap_1().items_center().text_xs().text_color(p.fg_dim).child(t);
        let badge = |id: &'static str, n: usize| div().id((id, ix)).tooltip(crate::tip("Number of entries in this section")).min_w(px(18.)).h(px(16.)).px_1().flex().items_center().justify_center().rounded_full().bg(p.border).text_color(p.fg).child(n.to_string());
        Some(match *gv.rows.get(ix)? {
            GRow::Msg(i) => div().w_full().h(px(ROW_H)).pl_3().flex().items_center().text_xs().text_color(p.fg_dim).child(gv.msgs.get(i)?.clone()).into_any_element(),
            GRow::PickHead(h) => {
                let t = gv.pick_heads.get(h)?.clone();
                let tip = if h == 0 && t == "LOCAL" { "Branches in this repository".to_string() } else { format!("Branches on the remote {} (a branch that also exists locally is under LOCAL)", t.to_lowercase()) };
                head("gv-ph", t).tooltip(crate::tip(tip)).into_any_element()
            }
            GRow::Pick(i) => {
                let b = gv.branches.get(i)?;
                let checked = !b.remote && gv.current.as_deref() == Some(b.name.as_str());
                let on = if checked { gv.viewed.is_none() } else { gv.viewed.as_deref() == Some(b.full.as_str()) };
                let full = b.full.clone();
                let shown = if b.remote { remote_of(&b.name).1.to_string() } else { b.name.clone() };
                // remote copies of a local branch, as chips (hidden from the remote sections)
                let twins = gv.pick_twins.get(i).cloned().unwrap_or_default();
                let chip_bg = p.border;
                row("gv-pb").cursor_pointer().when(on, |d| d.bg(p.selection)).when(!on, |d| d.hover(|d| d.bg(p.hover)))
                    .tooltip(crate::tip(format!("View {} (shows its history; does not check it out)", b.name)))
                    .child(svg().path("nib/git-branch.svg").size(px(13.)).flex_none().text_color(if checked { p.accent } else { p.fg_dim }))
                    .child(div().flex_1().min_w_0().truncate().child(shown))
                    .when(checked, |d| d.child(div().id(("gv-co", ix)).flex_none().px_1().rounded(px(3.)).text_xs().bg(p.accent.opacity(0.22)).text_color(p.fg)
                        .tooltip(crate::tip("The branch checked out in this folder (HEAD)")).child("checked out")))
                    .children(twins.into_iter().enumerate().map(|(k, (rname, rfull))| {
                        let tip = format!("View {rname}/{}, the copy on the remote {rname}", b.name);
                        div().id(("gv-tw", ix * 8 + k)).flex_none().px_1().rounded(px(3.)).text_xs().border_1().border_color(chip_bg).text_color(p.fg_dim).hover(|d| d.bg(chip_bg).text_color(p.fg))
                            .tooltip(crate::tip(tip)).child(rname)
                            .on_click(cx.listener(move |this, _, _, cx| { cx.stop_propagation(); this.gv_pick(Some(rfull.clone()), cx); }))
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| this.gv_pick(Some(full.clone()), cx))).into_any_element()
            }
            GRow::CmpHead => {
                let open = !gv.cmp_coll;
                let manual = gv.cmp_manual.is_some();
                head("gv-ch", String::new()).rounded(px(theme::CTRL)).cursor_pointer().hover(|d| d.bg(p.hover))
                    .tooltip(crate::tip("What each side has that the other does not, counted since they forked. Click to fold. Pick a branch above, or right-click a commit in History to compare commits"))
                    .child(crate::chev(open, p.fg_dim)).child("COMPARE").child(div().flex_1())
                    .when(manual, |d| d.child(icon_btn(("gv-cx", ix), "icons/close.svg", "Close this compare", p)
                        .on_click(cx.listener(|this, _, _, cx| { cx.stop_propagation(); this.gv_compare_close(cx); }))))
                    .on_click(cx.listener(|this, _, _, cx| { this.gv.cmp_coll ^= true; this.gv.rebuild(); cx.notify(); })).into_any_element()
            }
            GRow::CmpGrp(g) => {
                let grp = gv.cmp_groups.get(g)?;
                let open = gv.cmp_gcoll & (1 << g) == 0;
                let what = match grp.commits { Some(1) => "1 commit · ".to_string(), Some(c) => format!("{c} commits · "), None => String::new() };
                let has = !grp.files.is_empty();
                h_flex().id(("gv-cg", ix)).w_full().h(px(ROW_H)).mx_1().pl(px(12.)).pr_2().gap_1().items_center().rounded(px(theme::CTRL)).text_sm().text_color(p.fg)
                    .when(has, |d| d.cursor_pointer().hover(|d| d.bg(p.hover)))
                    .tooltip(crate::tip(grp.tip.clone()))
                    .child(if has { crate::chev(open, p.fg_dim).into_any_element() } else { div().w(px(14.)).flex_none().into_any_element() })
                    .child(v_flex().flex_1().min_w_0()
                        .child(div().truncate().child(grp.title.clone()))
                        .child(div().text_xs().text_color(p.fg_dim).child(if grp.files.is_empty() && grp.commits.unwrap_or(0) == 0 { "No differences".to_string() } else { format!("{what}{} file{}", grp.files.len(), if grp.files.len() == 1 { "" } else { "s" }) })))
                    .when(has, |d| d.on_click(cx.listener(move |this, _, _, cx| this.gv_toggle_group(g, cx)))).into_any_element()
            }
            GRow::HistHead => head("gv-hh", "HISTORY".into()).tooltip(crate::tip("Commits reachable from the shown branch, newest first")).child(div().flex_1()).child(badge("gv-hn", gv.commits.len())).into_any_element(),
            GRow::CmpFile(g, j) => {
                let (c, f) = gv.cmp_groups.get(g)?.files.get(j)?.clone();
                self.gv_file_row(("gv-cf", ix), c, f, 30., p, dark, "Open the diff of this change", cx.listener(move |this, _, _, cx| this.gv_open_compare_file(g, j, cx)))
            }
            GRow::File(j) => {
                let (c, f) = gv.files.get(j)?.clone();
                self.gv_file_row(("gv-f", ix), c, f, 22., p, dark, "Open the diff of this file in this commit", cx.listener(move |this, _, _, cx| this.gv_open_commit_file(j, cx)))
            }
            GRow::Commit(i) => {
                let c = gv.commits.get(i)?;
                let on = gv.open == Some(i);
                let picked = gv.cmp_pick.as_ref().is_some_and(|x| x.hash.as_deref() == Some(c.hash.as_str()));
                let short = git::short(&c.hash).to_string();
                let age = crate::blame::rel_time(crate::blame::now(), c.time);
                let sub = if c.subject.is_empty() { "(no message)".to_string() } else { c.subject.clone() };
                row("gv-c").cursor_pointer().when(on, |d| d.bg(p.selection)).when(!on, |d| d.hover(|d| d.bg(p.hover)))
                    .tooltip(crate::tip(format!("{} - {} - {}\n{}\nClick to show the files of this commit; right-click to compare it with another commit, the current branch or the working tree", c.hash, c.author, age, sub)))
                    .on_mouse_down(MouseButton::Right, cx.listener(move |this, ev: &MouseDownEvent, _, cx| { this.open_commit_menu(ev.position, i, cx); cx.stop_propagation(); }))
                    .child(crate::chev(on, p.fg_dim))
                    .child(v_flex().flex_1().min_w_0().child(div().truncate().child(sub))
                        .child(h_flex().gap_2().text_xs().text_color(p.fg_dim).overflow_hidden()
                            .child(div().flex_none().font_family(theme::mono_font()).text_color(p.accent).child(short))
                            .child(div().min_w_0().truncate().child(c.author.clone()))
                            .child(div().flex_none().child(age))
                            .when(picked, |d| d.child(div().flex_none().px_1().rounded(px(3.)).bg(p.accent.opacity(0.25)).text_color(p.fg).child("selected")))))
                    .on_click(cx.listener(move |this, _, _, cx| this.gv_toggle_commit(i, cx))).into_any_element()
            }
            GRow::More => {
                let busy = gv.log_busy;
                row("gv-more").justify_center().text_xs().text_color(p.accent).when(!busy, |d| d.cursor_pointer().hover(|d| d.bg(p.hover)))
                    .tooltip(crate::tip("Load the next 100 commits"))
                    .child(if busy { "Loading…" } else { "Load more" })
                    .when(!busy, |d| d.on_click(cx.listener(|this, _, _, cx| this.gv_load_log(cx)))).into_any_element()
            }
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn gv_file_row(&self, id: (&'static str, usize), code: char, path: String, indent: f32, p: Palette, dark: bool, tip: &str, on: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> AnyElement {
        let (dir, file) = match path.rsplit_once('/') { Some((d, f)) => (d.to_string(), f.to_string()), None => (String::new(), path.clone()) };
        let col = rgb(git::color(code, dark));
        h_flex().id(id).w_full().h(px(ROW_H)).mx_1().pl(px(indent)).pr_2().gap_2().items_center().rounded(px(theme::CTRL)).text_sm().text_color(p.fg).cursor_pointer().hover(|d| d.bg(p.hover))
            .tooltip(crate::tip(format!("{path} ({}) - {tip}", crate::git_code_tip(code, false))))
            .child(crate::icon_img(fileicons::file_id(&file)))
            .child(div().flex_none().max_w(px(160.)).truncate().text_color(col).when(code == 'D', |d| d.line_through()).child(file))
            .child(div().flex_1().min_w_0().truncate().text_xs().text_color(p.fg_dim).child(dir))
            .child(div().w(px(16.)).flex_none().text_xs().text_center().text_color(col).child(code.to_string()))
            .on_click(on).into_any_element()
    }
}

/// The lists of a compare of `a` with `b` (blocking; run off the UI thread).
/// Two commits that share history: "Only on b" (`a...b`) and "Only on a" (`b...a`), each with its commit count.
/// No common history: one list of every difference. `b` = working tree: what changed since `a`.
fn compare_job(repo: &std::path::Path, a: &Side, b: &Side) -> Result<(Vec<CmpGroup>, Option<String>), String> {
    let base = a.hash.clone().ok_or("Compare needs a commit on the left")?;
    let Some(tip) = b.hash.clone() else {
        let files = git::range_files(repo, &base, None, false)?;
        let title = format!("Changed since {}", a.label);
        let tip = format!("Files on disk now (committed or not) that differ from {}", a.desc());
        if files.is_empty() { return Ok((vec![], Some(format!("The working tree matches {}: nothing differs", a.label)))); }
        return Ok((vec![CmpGroup { title, tip, base, head: None, fork: false, commits: None, files }], None));
    };
    if base == tip { return Ok((vec![], Some("Both point to the same commit: nothing differs".into()))); }
    if !git::has_merge_base(repo, &base, &tip) {
        let files = git::range_files(repo, &base, Some(&tip), false)?;
        let g = CmpGroup { title: format!("All differences ({} → {})", a.label, b.label), tip: "These two share no history, so this lists every file that differs".into(), base, head: Some(tip), fork: false, commits: None, files };
        return Ok((vec![g], Some("No common history".into())));
    }
    let (only_a, only_b) = git::ahead_behind(repo, &base, &tip)?;
    let mk = |from: &Side, to: &Side, fh: &str, th: &str, n: usize| -> Result<CmpGroup, String> {
        Ok(CmpGroup {
            title: format!("Only on {}", to.label),
            tip: format!("Changes made on {} that {} does not have yet ({n} commit{}, counted since they forked); click a file for its diff", to.desc(), from.desc(), if n == 1 { "" } else { "s" }),
            base: fh.to_string(), head: Some(th.to_string()), fork: true, commits: Some(n),
            files: if n == 0 { vec![] } else { git::range_files(repo, fh, Some(th), true)? },
        })
    };
    // the two lists are independent git runs
    let (ga, gb) = std::thread::scope(|sc| {
        let h = sc.spawn(|| mk(b, a, &tip, &base, only_a));
        (mk(a, b, &base, &tip, only_b), h.join().unwrap_or_else(|_| Err("git failed".into())))
    });
    Ok((vec![ga?, gb?], None))
}
