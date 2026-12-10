//! File-tree context menu, inline rename / new file / new folder, recycle-bin delete, and the status-bar language picker.
//! Every file-system change goes through `fsys::safe_target` (inside the opened folder, links never followed).
use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::component::h_flex;
use gpui_kit::*;

use crate::buf::Buf;
use crate::input::LineInput;
use crate::theme::{self, Palette, RADIUS};
use crate::git::Kind;
use crate::{fileicons, fsys, hl, icon_img, name_of, Dialog, Nib, FF};

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum TAct { Sep, Open, OpenSide, Reveal, Terminal, SelCompare, CompareWith, CopyPath, CopyRel, Rename, Delete, NewFile, NewFolder, FindIn, Refresh,
    // Changes list entries only
    OpenChanges, RevealInTree, StageFile, DiscardFile,
    // Git tab History commits only
    GShow, GCmpHead, GCmpWork, GCmpPick, GCmpWithPick, GCopyHash }

/// A Changes list entry the menu was opened on: path relative to the repository, group, status code.
#[derive(Clone)]
pub(crate) struct GitTarget { pub path: String, pub kind: Kind, pub code: char }

/// Open tree context menu: where it was opened and the row it belongs to (None = empty area).
/// `git` is set for a menu opened on the Changes list (then `target` is that file's full path).
#[derive(Clone)]
pub(crate) struct TMenu { pub at: Point<Pixels>, pub target: Option<(PathBuf, bool)>, pub git: Option<GitTarget>, pub gc: Option<crate::gitview::Side> }

#[derive(Clone)]
pub(crate) enum EditKind { Rename(PathBuf), New { dir: PathBuf, folder: bool } }

/// Inline name input in the tree.
#[derive(Clone)]
pub(crate) struct TEdit { pub kind: EditKind, pub inp: LineInput, pub err: Option<String> }

/// Glob that matches exactly this folder's content in the search include filter (comma separated list, so escape specials).
pub(crate) fn include_glob(rel: &str) -> String {
    let mut o = String::new();
    for c in rel.chars() { if matches!(c, '*' | '?' | '[' | ']' | '{' | '}' | '!' | ',') { o.push('['); o.push(c); o.push(']'); } else { o.push(c); } }
    o
}

impl Nib {
    // ---------------- stubs for later workers ----------------
    // open_side lives in panes.rs

    fn tmsg(&mut self, title: &str, body: impl Into<String>) { self.dialog = Some(Dialog::Msg(title.into(), body.into())); }

    fn guard(&self, p: &std::path::Path, allow_root: bool) -> Result<PathBuf, String> {
        let root = self.root.as_ref().ok_or("No folder is open")?;
        fsys::safe_target(root, p, allow_root)
    }

    // ---------------- context menu ----------------
    pub(crate) fn open_tree_menu(&mut self, at: Point<Pixels>, target: Option<(PathBuf, bool)>, cx: &mut Context<Self>) {
        if self.root.is_none() { return; }
        self.tedit_cancel();
        self.menu = None; self.col_menu = None; self.lang_menu = None;
        if let Some((p, _)) = &target { self.selected = Some(p.clone()); }
        self.tree_focus = true; self.find_active = false;
        self.tmenu = Some(TMenu { at, target, git: None, gc: None });
        cx.notify();
    }

    /// Right-click on a Changes list entry.
    pub(crate) fn open_change_menu(&mut self, at: Point<Pixels>, path: String, kind: Kind, code: char, cx: &mut Context<Self>) {
        let Some(repo) = self.git_root.clone() else { return };
        self.tedit_cancel();
        self.menu = None; self.col_menu = None; self.lang_menu = None;
        self.sel_change = Some((path.clone(), kind));
        self.tmenu = Some(TMenu { at, target: Some((repo.join(&path), false)), git: Some(GitTarget { path, kind, code }), gc: None });
        cx.notify();
    }

    pub(crate) fn change_menu_items(&self, g: &GitTarget) -> Vec<(String, String, TAct)> {
        use TAct::*;
        let s = |l: &str, a| (l.to_string(), String::new(), a);
        let gone = g.code == 'D';
        let mut v = vec![s("Open Changes", OpenChanges)];
        if !gone { v.extend([s("Open File", Open), s("Open to the Side", OpenSide)]); }
        v.push(s("", Sep));
        v.push(s(if gone { "Reveal Folder in Files" } else { "Reveal in Files" }, RevealInTree));
        if !gone { v.push(s(&format!("Reveal in {}", fsys::FM_LABEL), Reveal)); }
        v.extend([s("", Sep), s("Copy Path", CopyPath), s("Copy Relative Path", CopyRel)]);
        match g.kind {
            Kind::Conflict => {}
            Kind::Staged => v.extend([s("", Sep), s("Unstage Changes", StageFile)]),
            Kind::Unstaged | Kind::Untracked => v.extend([s("", Sep), s("Stage Changes", StageFile), s(if g.kind == Kind::Untracked { "Delete File..." } else { "Discard Changes..." }, DiscardFile)]),
        }
        v
    }

    /// Changes list menu actions; file actions (open, copy, explorer) go through `tree_act`.
    pub(crate) fn change_act(&mut self, a: TAct, g: GitTarget, cx: &mut Context<Self>) {
        let Some(repo) = self.git_root.clone() else { return };
        let full = repo.join(&g.path);
        match a {
            TAct::OpenChanges => self.open_diff_for(g.path, g.kind, cx),
            TAct::RevealInTree => self.reveal_in_tree(full, cx),
            TAct::StageFile => self.file_op(&g.path, g.kind, cx),
            TAct::DiscardFile => self.dialog = Some(Dialog::Discard(g.path, g.kind)),
            TAct::Reveal => if let Err(e) = fsys::reveal(&full, false) { self.tmsg(&format!("Reveal in {}", fsys::FM_LABEL), format!("Could not start {}: {e}", fsys::FILE_MANAGER)); },
            _ => { self.tree_act(a, Some((full, false)), cx); return; }
        }
        cx.notify();
    }

    /// Switch the sidebar to Files, expand the folders down to `path` and select it (its nearest existing folder when
    /// the file is gone, e.g. a deleted file in the Changes list).
    pub(crate) fn reveal_in_tree(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let Some(rel) = fsys::rel_path(&root, &path) else { self.tmsg("Reveal in Files", format!("{} is outside the open folder.", path.display())); return };
        self.tedit_cancel();
        self.side_changes = false; self.side_search = false; self.find_active = false;
        let comps: Vec<&str> = rel.split('/').filter(|c| !c.is_empty()).collect();
        let (mut cur, mut found) = (root.clone(), None);
        for (k, c) in comps.iter().enumerate() {
            let next = cur.join(c);
            let Some(ix) = self.rows.iter().position(|r| r.path == next) else { break };
            if k + 1 < comps.len() && self.rows[ix].is_dir && !self.rows[ix].expanded { self.toggle_dir(ix, cx); }
            found = Some(ix);
            cur = next;
        }
        match found {
            Some(ix) => {
                self.selected = Some(self.rows[ix].path.clone());
                self.tree_scroll.scroll_to_item_strict(ix, ScrollStrategy::Center);
            }
            None => self.selected = None,
        }
        self.tree_focus = true;
        cx.notify();
    }

    pub(crate) fn tree_menu_items(&self, t: &Option<(PathBuf, bool)>) -> Vec<(String, String, TAct)> {
        use TAct::*;
        let s = |l: &str, h: &str, a| (l.to_string(), h.to_string(), a);
        let sep = || s("", "", Sep);
        match t {
            None => vec![s("New File", "", NewFile), s("New Folder", "", NewFolder), sep(), s("Refresh", "", Refresh), s(&format!("Reveal Root in {}", fsys::FM_LABEL), "", Reveal)],
            Some((p, false)) => {
                let mut v = vec![s("Open", "", Open), s("Open to the Side", "", OpenSide), sep(), s(&format!("Reveal in {}", fsys::FM_LABEL), "", Reveal), sep(), s("Select for Compare", "", SelCompare)];
                if let Some(c) = self.compare_sel.as_ref().filter(|c| *c != p) { v.push((format!("Compare with Selected"), name_of(c), CompareWith)); }
                v.extend([sep(), s("Copy Path", "", CopyPath), s("Copy Relative Path", "", CopyRel), sep(), s("Rename", "F2", Rename), s("Delete", "Del", Delete)]);
                v
            }
            Some((_, true)) => vec![s("New File", "", NewFile), s("New Folder", "", NewFolder), sep(), s(&format!("Reveal in {}", fsys::FM_LABEL), "", Reveal), s("Open in Integrated Terminal", "", Terminal),
                s("Find in Folder...", "", FindIn), sep(), s("Copy Path", "", CopyPath), s("Copy Relative Path", "", CopyRel), sep(), s("Rename", "F2", Rename), s("Delete", "Del", Delete), sep(), s("Refresh", "", Refresh)],
        }
    }

    pub(crate) fn tree_menu_popup(&self, m: &TMenu, p: Palette, cx: &mut Context<Self>) -> Div {
        let items = match (&m.git, &m.gc) { (_, Some(c)) => self.gv_commit_menu_items(c), (Some(g), _) => self.change_menu_items(g), _ => self.tree_menu_items(&m.target) };
        let seps = items.iter().filter(|i| i.2 == TAct::Sep).count() as f32;
        let (w, h) = (260.0f32, (items.len() as f32 - seps) * 28.0 + seps * 9.0 + 10.0);
        let x = f32::from(m.at.x).min(self.vp_w - w - 4.0).max(4.0);
        let y = f32::from(m.at.y).min(self.vp_h - h - 4.0).max(4.0);
        let dark = self.mode.is_dark();
        let bg: Hsla = if dark { hsla(0., 0., 0.17, 1.) } else { hsla(0., 0., 0.98, 1.) };
        let (target, git, gc) = (m.target.clone(), m.git.clone(), m.gc.clone());
        div().absolute().top(px(y)).left(px(x)).occlude().w(px(w)).p_1().rounded(px(RADIUS)).bg(bg).shadow_lg()
            .border_1().border_color(p.border).text_sm().text_color(p.fg).flex().flex_col()
            .children(items.into_iter().enumerate().map(|(k, (label, hint, act))| {
                if act == TAct::Sep { return div().h(px(1.)).mx_2().my_1().bg(p.border).into_any_element(); }
                let (t, g, c) = (target.clone(), git.clone(), gc.clone());
                h_flex().id(("tm", k)).h(px(28.)).px_2().gap_6().items_center().justify_between().rounded(px(theme::CTRL)).cursor_pointer()
                    .hover(|d| d.bg(p.hover)).active(|d| d.bg(p.border))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tmenu = None;
                        match (g.clone(), c.clone()) { (_, Some(c)) => this.gv_commit_act(act, c, cx), (Some(g), _) => this.change_act(act, g, cx), _ => this.tree_act(act, t.clone(), cx) }
                        cx.notify();
                    }))
                    .tooltip(crate::tip(match act { TAct::Sep => "", TAct::Open => "Open this file in a tab", TAct::OpenSide => "Open this file in the pane on the other side", TAct::Reveal => fsys::REVEAL_TIP, TAct::Terminal => "Open the built-in terminal in this folder", TAct::SelCompare => "Remember this file, then pick another and choose Compare with Selected", TAct::CompareWith => "Open a side-by-side compare of the remembered file and this one", TAct::CopyPath => "Copy the full path to the clipboard", TAct::CopyRel => "Copy the path relative to the open folder", TAct::Rename => "Rename it in place", TAct::Delete => fsys::DELETE_TIP, TAct::NewFile => "Create a new file here", TAct::NewFolder => "Create a new folder here", TAct::FindIn => "Search for text in this folder only", TAct::Refresh => "Re-read the file tree from disk", TAct::OpenChanges => "Open this file's diff", TAct::RevealInTree => "Switch to Files and select this file in the tree", TAct::StageFile => "Stage this file, or unstage it if it is already staged", TAct::DiscardFile => "Discard the changes in this file; asks first, cannot be undone", TAct::GShow => "List the files this commit changed", TAct::GCmpHead => "Show what differs between this commit and the current branch", TAct::GCmpWork => "Show what differs between this commit and the files on disk now, including uncommitted changes", TAct::GCmpPick => "Remember this commit, then right-click another and choose Compare with Selected", TAct::GCmpWithPick => "Compare the remembered commit (left) with this one (right)", TAct::GCopyHash => "Copy the full commit hash to the clipboard" })).child(div().child(label)).child(div().text_xs().text_color(p.fg_dim).truncate().max_w(px(110.)).child(hint))
                    .into_any_element()
            }))
    }

    pub(crate) fn tree_act(&mut self, a: TAct, t: Option<(PathBuf, bool)>, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let (path, is_dir) = match &t { Some((p, d)) => (p.clone(), *d), None => (root.clone(), true) };
        match a {
            TAct::Sep => {}
            TAct::Open => self.open_file(path, cx),
            TAct::OpenSide => self.open_side(path, cx),
            TAct::Reveal => match self.guard(&path, true) {
                Ok(p) => if let Err(e) = fsys::reveal(&p, is_dir) { self.tmsg(&format!("Reveal in {}", fsys::FM_LABEL), format!("Could not start {}: {e}", fsys::FILE_MANAGER)); },
                Err(e) => self.tmsg(&format!("Reveal in {}", fsys::FM_LABEL), e),
            },
            TAct::Terminal => match self.guard(&path, true) {
                Ok(p) => self.term_open_in(if is_dir { p } else { p.parent().map(|x| x.to_path_buf()).unwrap_or(p) }, cx),
                Err(e) => self.tmsg("Terminal", e),
            },
            TAct::SelCompare => self.compare_sel = Some(path),
            TAct::CompareWith => if let Some(a) = self.compare_sel.clone() { self.compare_files(a, path, cx); },
            TAct::CopyPath => cx.write_to_clipboard(ClipboardItem::new_string(path.display().to_string())),
            TAct::CopyRel => {
                let rel = fsys::rel_path(&root, &path).filter(|r| !r.is_empty()).map(|r| if cfg!(windows) { r.replace('/', "\\") } else { r }).unwrap_or_else(|| ".".into());
                cx.write_to_clipboard(ClipboardItem::new_string(rel));
            }
            TAct::Rename => self.start_rename(path, cx),
            TAct::Delete => self.delete_ask(path, is_dir),
            TAct::NewFile | TAct::NewFolder => {
                let dir = match &t { None => root.clone(), Some(_) if is_dir => path, Some(_) => path.parent().map(|p| p.to_path_buf()).unwrap_or(root.clone()) };
                self.start_new(dir, a == TAct::NewFolder, cx);
            }
            TAct::FindIn => {
                let rel = fsys::rel_path(&root, &path).unwrap_or_default();
                self.find.inc.set(&include_glob(&rel)); self.find.inc.deselect();
                self.find.show_filters = true; self.side_search = true; self.side_changes = false;
                self.find_active = true; self.find.focus = FF::Q;
                if !self.find.q.text.is_empty() { self.folder_search(cx); }
                self.save_settings();
            }
            TAct::Refresh => self.refresh_tree(cx),
            TAct::OpenChanges | TAct::StageFile | TAct::DiscardFile | TAct::GShow | TAct::GCmpHead | TAct::GCmpWork | TAct::GCmpPick | TAct::GCmpWithPick | TAct::GCopyHash => {}
            TAct::RevealInTree => self.reveal_in_tree(path, cx),
        }
        cx.notify();
    }

    // ---------------- inline edit (rename / new) ----------------
    /// Drop the inline input (and its placeholder row).
    pub(crate) fn tedit_cancel(&mut self) {
        if self.tedit.take().is_some() { self.rows.retain(|r| !r.ph); }
    }

    pub(crate) fn start_rename(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.root.as_ref() == Some(&path) { return; }
        if let Err(e) = self.guard(&path, false) { self.tmsg("Rename", e); return; }
        self.tedit_cancel();
        let mut inp = LineInput::default();
        inp.set(&name_of(&path));
        self.selected = Some(path.clone());
        self.tree_focus = true;
        self.tedit = Some(TEdit { kind: EditKind::Rename(path), inp, err: None });
        cx.notify();
    }

    pub(crate) fn start_new(&mut self, dir: PathBuf, folder: bool, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        if let Err(e) = self.guard(&dir, true) { self.tmsg("New", e); return; }
        self.tedit_cancel();
        self.side_search = false; self.side_changes = false;
        let (ix, depth) = if dir == root { (0, 0) } else {
            let Some(dix) = self.rows.iter().position(|r| r.path == dir) else { self.tmsg("New", "The folder is not visible in the tree"); return };
            if !self.rows[dix].expanded { self.toggle_dir(dix, cx); }
            (dix + 1, self.rows[dix].depth + 1)
        };
        let ph = fsys::Row { path: dir.join("<new>"), name: String::new(), is_dir: folder, depth, size: 0, modified: None, created: None, expanded: false, ph: true };
        self.rows.insert(ix.min(self.rows.len()), ph);
        self.tedit = Some(TEdit { kind: EditKind::New { dir, folder }, inp: LineInput::default(), err: None });
        self.tree_focus = true; self.find_active = false;
        self.tree_scroll.scroll_to_item_strict(ix, ScrollStrategy::Nearest);
        cx.notify();
    }

    pub(crate) fn tedit_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let key = k.key.as_str();
        match key {
            "escape" => { self.tedit_cancel(); }
            "enter" => self.tedit_commit(cx),
            "tab" | "up" | "down" | "pageup" | "pagedown" => {}
            _ => {
                if let Some(e) = self.tedit.as_mut() {
                    if e.inp.handle(k, cx) == Some(true) {
                        e.err = if e.inp.text.is_empty() { None } else { fsys::name_error(&e.inp.text) };
                    }
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn tedit_commit(&mut self, cx: &mut Context<Self>) {
        let Some(e) = self.tedit.clone() else { return };
        let name = e.inp.text.clone();
        let fail = |this: &mut Self, m: String| { if let Some(t) = this.tedit.as_mut() { t.err = Some(m); } };
        if let Some(m) = fsys::name_error(&name) { fail(self, m); return; }
        let Some(root) = self.root.clone() else { return };
        match e.kind {
            EditKind::Rename(old) => {
                let old_name = name_of(&old);
                if name == old_name { self.tedit_cancel(); return; }
                let Some(parent) = old.parent().map(|p| p.to_path_buf()) else { return };
                let new = parent.join(&name);
                if let Err(m) = fsys::safe_target(&root, &old, false).and_then(|_| fsys::safe_target(&root, &new, false)) { fail(self, m); return; }
                if std::fs::symlink_metadata(&new).is_ok() && name.to_lowercase() != old_name.to_lowercase() { fail(self, "A file or folder with this name already exists".into()); return; }
                self.tedit_cancel();
                if let Err(m) = self.rename_path(&old, &new, cx) { self.tmsg("Rename failed", m); }
                self.selected = Some(new);
                self.refresh_tree(cx);
            }
            EditKind::New { dir, folder } => {
                let new = dir.join(&name);
                if let Err(m) = fsys::safe_target(&root, &new, false) { fail(self, m); return; }
                if std::fs::symlink_metadata(&new).is_ok() { fail(self, "A file or folder with this name already exists".into()); return; }
                let r = if folder { std::fs::create_dir(&new) } else { std::fs::OpenOptions::new().write(true).create_new(true).open(&new).map(|_| ()) };
                self.tedit_cancel();
                match r {
                    Ok(()) => {
                        self.selected = Some(new.clone());
                        self.refresh_tree(cx);
                        if !folder { self.open_file(new, cx); }
                    }
                    Err(e) => self.tmsg(if folder { "New Folder failed" } else { "New File failed" }, e.to_string()),
                }
            }
        }
        cx.notify();
    }

    /// Rename on disk and keep open tabs pointing at the new path. Mapped files are released first so Windows allows the rename.
    fn rename_path(&mut self, old: &std::path::Path, new: &std::path::Path, cx: &mut Context<Self>) -> Result<(), String> {
        let under: Vec<usize> = (0..self.tabs.len()).filter(|&i| self.tabs[i].diff.is_none() && self.tabs[i].path.starts_with(old)).collect();
        let mapped: Vec<usize> = under.iter().copied().filter(|&i| matches!(self.tabs[i].buf, Buf::Map(_))).collect();
        for &i in &mapped {
            let t = &mut self.tabs[i];
            t.buf = Buf::Err("Renaming...".into());
            let f = t.hl.borrow().forced();
            t.hl.borrow_mut().set_forced(f, &t.path);
        }
        let r = std::fs::rename(old, new).map_err(|e| e.to_string());
        for &i in &under {
            let rel = self.tabs[i].path.strip_prefix(old).map(|r| r.to_path_buf()).unwrap_or_default();
            let t = &mut self.tabs[i];
            if r.is_ok() {
                t.path = if rel.as_os_str().is_empty() { new.to_path_buf() } else { new.join(rel) };
                t.name = name_of(&t.path);
                t.hl.borrow_mut().renamed(&t.path);
            }
        }
        for i in mapped { let p = self.tabs[i].path.clone(); self.tabs[i].buf = Self::load_buf(&p, cx); }
        if r.is_ok() {
            let fix = |p: &mut Option<PathBuf>| if let Some(x) = p.as_ref().filter(|x| x.starts_with(old)) { *p = Some(new.join(x.strip_prefix(old).unwrap_or(std::path::Path::new("")))); };
            fix(&mut self.selected); fix(&mut self.compare_sel);
        }
        r
    }

    // ---------------- delete ----------------
    pub(crate) fn delete_ask(&mut self, path: PathBuf, is_dir: bool) {
        if self.root.as_ref() == Some(&path) { return; }
        if let Err(e) = self.guard(&path, false) { self.tmsg("Delete", e); return; }
        let dirty = self.tabs.iter().filter(|t| t.diff.is_none() && t.path.starts_with(&path) && matches!(&t.buf, Buf::Edit(e) if e.dirty())).count();
        self.dialog = Some(Dialog::Trash(path, is_dir, dirty));
    }

    pub(crate) fn trash_run(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let target = match fsys::safe_target(&root, &path, false) { Ok(t) => t, Err(e) => { self.tmsg("Delete", e); return } };
        let mut i = self.tabs.len();
        while i > 0 { i -= 1; if self.tabs[i].diff.is_none() && self.tabs[i].path.starts_with(&path) { self.close_tab(i, cx); } }
        if self.selected.as_ref().is_some_and(|s| s.starts_with(&path)) { self.selected = None; }
        if self.compare_sel.as_ref().is_some_and(|s| s.starts_with(&path)) { self.compare_sel = None; }
        self.tedit_cancel();
        self.dialog = Some(Dialog::Busy(fsys::TRASH.into(), format!("Moving {} to the {}...", name_of(&path), fsys::TRASH)));
        cx.spawn(async move |this, cx| {
            // a just-closed mapped file may stay busy for a moment (indexing thread): retry briefly
            let r = cx.background_spawn(async move {
                let mut r = Err(String::new());
                for _ in 0..6 { r = fsys::trash(&target); if r.is_ok() { break; } std::thread::sleep(Duration::from_millis(150)); }
                r
            }).await;
            this.update(cx, |t, cx| {
                match r { Ok(()) => { if matches!(t.dialog, Some(Dialog::Busy(..))) { t.dialog = None; } } Err(e) => t.dialog = Some(Dialog::Msg("Delete failed".into(), e)) }
                t.refresh_tree(cx);
            }).ok();
        }).detach();
        cx.notify();
    }

    /// F2 / Delete on the selected tree row (only while the tree has focus).
    pub(crate) fn tree_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(sel) = self.selected.clone() else { return false };
        let is_dir = self.rows.iter().find(|r| r.path == sel).map(|r| r.is_dir);
        let Some(is_dir) = is_dir else { return false };
        match key {
            "f2" => { self.start_rename(sel, cx); true }
            "delete" => { self.delete_ask(sel, is_dir); cx.notify(); true }
            _ => false,
        }
    }

    /// Inline name input (placeholder row of New File / New Folder, or the name cell of a renamed row).
    pub(crate) fn tree_input(e: &TEdit, p: Palette) -> Div {
        let inp = &e.inp;
        let base = div().h(px(20.)).px_1().flex().flex_1().min_w_0().items_center().rounded(px(4.)).bg(p.editor)
            .border_1().border_color(if e.err.is_some() { p.error } else { p.accent }).text_sm().overflow_hidden().whitespace_nowrap().text_color(p.fg).cursor_text();
        base.child(crate::input::text_row(inp, true, p, 14., None))
    }

    pub(crate) fn tree_icon_for_input(e: &TEdit) -> Img {
        let folder = matches!(e.kind, EditKind::New { folder: true, .. });
        icon_img(fileicons::icon_id(&e.inp.text, folder, false))
    }

    // ---------------- status-bar language picker ----------------
    pub(crate) fn lang_toggle(&mut self, cx: &mut Context<Self>) {
        self.tmenu = None; self.menu = None; self.col_menu = None; self.tedit_cancel();
        self.lang_menu = if self.lang_menu.is_some() { None } else { Some(LineInput::default()) };
        cx.notify();
    }

    /// Rows shown in the picker for the current filter: (label, language; None = Auto-detect).
    pub(crate) fn lang_items(&self) -> Vec<(&'static str, Option<hl::Lang>)> {
        let f = self.lang_menu.as_ref().map(|i| i.text.trim().to_lowercase()).unwrap_or_default();
        let mut v: Vec<(&'static str, Option<hl::Lang>)> = vec![];
        if f.is_empty() || "auto-detect".contains(&f) { v.push(("Auto-detect", None)); }
        v.extend(hl::languages().into_iter().filter(|(n, _)| f.is_empty() || n.to_lowercase().contains(&f)).map(|(n, l)| (n, Some(l))));
        v
    }

    pub(crate) fn set_lang(&mut self, l: Option<hl::Lang>, cx: &mut Context<Self>) {
        self.lang_menu = None;
        if let Some(t) = self.tabs.get(self.active) { t.hl.borrow_mut().set_forced(l, &t.path); }
        cx.notify();
    }

    pub(crate) fn lang_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        match k.key.as_str() {
            "escape" => self.lang_menu = None,
            "enter" => { if let Some((_, l)) = self.lang_items().first().copied() { self.set_lang(l, cx); } }
            _ => {
                if let Some(i) = self.lang_menu.as_mut() { i.handle(k, cx); }
            }
        }
        cx.notify();
    }

    pub(crate) fn lang_popup(&self, p: Palette, cx: &mut Context<Self>) -> Option<Div> {
        let inp = self.lang_menu.as_ref()?;
        let dark = self.mode.is_dark();
        let bg: Hsla = if dark { hsla(0., 0., 0.17, 1.) } else { hsla(0., 0., 0.98, 1.) };
        let b = self.lang_b.get();
        let (w, max_h) = (230.0f32, 360.0f32);
        let right = f32::from(b.origin.x + b.size.width);
        let left = (right - w).max(8.0);
        let bottom = (self.vp_h - f32::from(b.origin.y) + 4.0).max(STATUS_BOTTOM);
        let cur = self.tabs.get(self.active).and_then(|t| t.hl.borrow().forced());
        let items = self.lang_items();
        let list = div().id("lang-list").flex().flex_col().max_h(px(max_h - 48.0)).overflow_y_scroll().children(items.into_iter().enumerate().map(|(i, (name, l))| {
            let on = l == cur;
            h_flex().id(("lg", i)).h(px(26.)).flex_none().px_2().gap_2().items_center().rounded(px(theme::CTRL)).cursor_pointer()
                .hover(|d| d.bg(p.hover)).active(|d| d.bg(p.border))
                .tooltip(crate::tip(if l.is_none() { "Detect the language from the file name and content".to_string() } else { format!("Highlight this file as {name}") })).on_click(cx.listener(move |this, _, _, cx| this.set_lang(l, cx)))
                .child(div().w(px(12.)).child(if on { "✓" } else { "" })).child(name)
        }));
        Some(div().absolute().bottom(px(bottom)).left(px(left)).occlude().w(px(w)).max_h(px(max_h)).p_1().gap_1().rounded(px(RADIUS)).bg(bg).shadow_lg()
            .border_1().border_color(p.border).text_sm().text_color(p.fg).flex().flex_col()
            .child(crate::input_box(inp, true, p, "Select language mode"))
            .child(list))
    }
}

const STATUS_BOTTOM: f32 = crate::STATUS_H + 4.0;

#[cfg(test)]
mod tests {
    use super::include_glob;
    #[test]
    fn include_globs_escape_specials() {
        assert_eq!(include_glob("src/app"), "src/app");
        assert_eq!(include_glob("a,b"), "a[,]b");
        assert_eq!(include_glob("x[1]*"), "x[[]1[]][*]");
        assert_eq!(include_glob(""), "");
    }
}
