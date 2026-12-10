#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod assoc;
mod blame;
mod branding;
mod buf;
mod cli;
mod compare;
mod doc;
mod imgview;
mod preview;
mod sqlview;
mod structview;
mod views;
mod panes;
mod quick;
mod fileicons;
mod fsys;
mod git;
mod gitview;
mod hl;
mod ime;
mod input;
mod merge;
mod mermaid;
mod patch;
mod review;
mod search;
mod sys;
mod term;
mod theme;
mod treeops;
#[cfg(windows)]
mod webview;
#[cfg(not(windows))]
#[path = "webview_stub.rs"]
mod webview;

use std::{cell::Cell, path::PathBuf, rc::Rc, sync::{atomic::{AtomicBool, Ordering}, Arc}};

use buf::{col_at, disp_col, expand, Buf, Editor, Pos, Sel, Snap, EDIT_LIMIT, TAB};
use doc::Doc;
use fsys::{fmt_size, fmt_time, Row};
use gpui_kit::component::{h_flex, scroll::Scrollbar, v_flex, ThemeMode, TitleBar};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use input::LineInput;
use search::{Hit, Opts};
use review::DiffTab;
use hl::KColor as _;
use theme::{palette, Palette, RADIUS};
use treeops::{EditKind, TEdit, TMenu};

/// Status bar height.
const STATUS_H: f32 = 24.0;

/// `menu` value meaning "hamburger open, no submenu yet".
const HAM: usize = usize::MAX;
const MENUS: [&str; 6] = ["File", "Edit", "View", "Git", "Terminal", "Help"];
const ICON_PNG: &[u8] = include_bytes!("../../../assets/icon/app-44.png");

/// Actions reachable from the title-bar menus.
#[derive(Clone, Copy, PartialEq)]
enum Act {
    Sep, Off, OpenFile, OpenFolder, CloseTab, Save, SaveAll, Quit, Find, Replace, FindInFiles, Goto, QuickOpen,
    CompareFiles, CompareActive, TermToggle, TermNew, TermSplit, BlameInline, BlameGutter, Col(u8), SplitRight, JoinPane, FocusNext, Theme(Option<bool>), GitChanges, GitRefresh, Install, Remove, Purge, GetGit, About, Share, PathToggle, Assoc,
}

#[derive(Clone)]
enum Dialog { Msg(String, String), Purge, /// Git is missing: download portable Git / winget.
    GetGit, Discard(String, git::Kind), /// Move to Recycle Bin: path, is_dir, open tabs with unsaved changes inside it.
    Trash(PathBuf, bool, usize), /// Background job running; no buttons, swallows keys.
    Busy(String, String), /// Confirm opening a link from the preview.
    Link(String), /// Confirm running a page's scripts in the webview preview (tab id).
    Scripts(u64), /// 'Share over web' (see cli.rs).
    Share(cli::Share), /// Default-editor result: text, registered, some types picked for another app in Windows.
    Assoc(String, bool, bool), /// Confirm 'Replace all' in the folder search: matches, files, open tabs among them.
    ReplaceAll(usize, usize, usize) }

/// What was given on the command line.
#[derive(Clone)]
enum Target { None, File(PathBuf), Folder(PathBuf) }

/// Line text (tabs expanded) with token colours applied.
fn styled_line(text: &str, spans: hl::Spans, p: &Palette) -> AnyElement {
    if spans.is_empty() { return expand(text).into_any_element(); }
    let tabs = text.contains('\t');
    let (s, map): (String, Option<Vec<usize>>) = if tabs {
        let mut map = vec![0usize; text.len() + 1];
        let mut o = String::with_capacity(text.len() + 8);
        let mut c = 0;
        for (bi, ch) in text.char_indices() {
            map[bi] = o.len();
            if ch == '\t' { let n = TAB - c % TAB; for _ in 0..n { o.push(' '); } c += n; } else { o.push(ch); c += 1; }
        }
        map[text.len()] = o.len();
        (o, Some(map))
    } else { (text.to_string(), None) };
    let hs: Vec<(std::ops::Range<usize>, HighlightStyle)> = spans.into_iter().filter_map(|(r, k)| {
        let col = k.color(p)?;
        let r = match &map { Some(m) => m[r.start.min(text.len())]..m[r.end.min(text.len())], None => r.start.min(s.len())..r.end.min(s.len()) };
        (r.end > r.start).then(|| (r, HighlightStyle { color: Some(col), ..Default::default() }))
    }).collect();
    StyledText::new(s).with_highlights(hs).into_any_element()
}

/// Command-line arguments without panicking on non-Unicode (lossy).
fn args_lossy() -> Vec<String> { std::env::args_os().map(|a| a.to_string_lossy().into_owned()).collect() }

fn name_of(p: &PathBuf) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}

/// Drop the Windows verbatim prefix that canonicalize adds.
fn clean(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy().into_owned();
    if let Some(r) = s.strip_prefix(r"\\?\UNC\") { return PathBuf::from(format!(r"\\{r}")); }
    match s.strip_prefix(r"\\?\") { Some(r) if r.as_bytes().get(1) == Some(&b':') => PathBuf::from(r), _ => p }
}

struct Tab {
    /// Stable id (indices shift when tabs close); modals refer to tabs by id.
    id: u64,
    path: PathBuf,
    name: String,
    buf: Buf,
    scroll: UniformListScrollHandle,
    hscroll: f32,
    max_w: Rc<Cell<f32>>,
    sel: Sel,
    goal: Option<f32>,
    hint: Option<String>,
    hl: Rc<std::cell::RefCell<hl::Hl>>,
    diff: Option<DiffTab>,
    blame: blame::BlameState,
    x: views::TabX,
}

#[derive(Clone, Copy, PartialEq)]
enum FF { Q, R, Inc, Exc }

struct Find {
    q: LineInput,
    r: LineInput,
    opts: Opts,
    focus: FF,
    replace: bool,
    matches: Arc<Vec<(u64, u64)>>,
    capped: bool,
    cur: Option<usize>,
    err: Option<String>,
    busy: bool,
    gen: u64,
    select_next: bool,
    pending_replace: bool,
    hits: Vec<Hit>,
    hit_files: usize,
    hit_capped: bool,
    folder_busy: bool,
    folder_done: bool,
    cancel: Arc<AtomicBool>,
    scan_cancel: Arc<AtomicBool>,
    notice: Option<String>,
    inc: LineInput,
    exc: LineInput,
    use_ignore: bool,
    show_filters: bool,
    /// Folder search while typing (300 ms debounce) instead of on Enter; saved in settings.
    live: bool,
    /// Bumped on every query change and every run; a pending debounce timer only fires if it still matches.
    live_gen: u64,
    /// Files (relative path) whose hits are folded in the result list.
    collapsed: std::collections::HashSet<String>,
    groups: Vec<search::Group>,
    /// Flattened list rows (file headers + hits) the virtual list draws.
    frows: Vec<search::FRow>,
    /// Regex and options of the run that produced `hits` (used for the replacement preview and the replace itself).
    hit_re: Option<regex::bytes::Regex>,
    hit_opts: Opts,
    /// `live_gen` value the current `hits` were computed under; the hits are actionable only while it still equals `live_gen`.
    hits_gen: u64,
    /// Bumped whenever `hits` changes (new results, dismiss, clear); the confirm dialog remembers it.
    hits_ver: u64,
    dlg_ver: u64,
    /// Where each file's hits came from (tab buffer + version, or disk).
    srcs: std::collections::HashMap<PathBuf, search::Src>,
    /// Files skipped by the last search because their text is not UTF-8.
    skipped_files: usize,
    /// A folder replace is running in the background.
    rep_busy: bool,
    /// Result of the last folder replace, shown under the result summary.
    rep_notice: Option<String>,
}

/// Which folder-search hits a replace or dismiss acts on: every hit, the hits of file group n, or one hit.
#[derive(Clone, Copy, Debug, PartialEq)]
enum RScope { All, File(usize), One(usize) }

struct Nib {
    wv: Rc<webview::Wv>,
    mmd: Rc<std::cell::RefCell<mermaid::Cache>>,
    target: Target,
    root: Option<PathBuf>,
    rows: Vec<Row>,
    selected: Option<PathBuf>,
    tree_scroll: UniformListScrollHandle,
    hits_scroll: UniformListScrollHandle,
    tabs: Vec<Tab>,
    active: usize,
    mode: ThemeMode,
    focus: FocusHandle,
    goto: Option<String>,
    focused_once: bool,
    sidebar_w: f32,
    cols: u8,
    col_menu: Option<Point<Pixels>>,
    drag_sidebar: bool,
    dragging: bool,
    panes: panes::Panes,
    pui: panes::PaneUi,
    cw: f32,
    find: Find,
    find_open: bool,
    side_search: bool,
    find_active: bool,
    confirm: Option<u64>,
    tab_seq: u64,
    /// Quit requested while tabs are dirty.
    quit_confirm: bool,
    /// File changed on disk before save: (tab, close tab afterwards).
    conflict: Option<(u64, bool)>,
    side_changes: bool,
    gv: gitview::GitView,
    git_root: Option<PathBuf>,
    /// Session-only trust for running git in this folder: None = not asked yet.
    git_trust: Option<bool>,
    git_op_err: Option<String>,
    changes: Vec<git::Change>,
    /// is_dir of the selected tree path, cached (no stat per frame).
    sel_dir: std::cell::RefCell<Option<(PathBuf, bool)>>,
    deco: std::collections::HashMap<String, char>,
    dots: std::collections::HashMap<String, char>,
    ch_coll: u8,
    crows: Vec<review::CRow>,
    changes_scroll: UniformListScrollHandle,
    git_busy: bool,
    git_again: bool,
    git_err: Option<String>,
    /// The "Git is not installed" dialog was shown once this session (not again on every refresh).
    git_offered: bool,
    sel_change: Option<(String, git::Kind)>,
    terms: Vec<term::TermPanel>,
    term_act: usize,
    term_open: bool,
    term_focus: bool,
    term_h: f32,
    term_drag: bool,
    term_sel: bool,
    term_seq: u64,
    tcw: f32,
    vp_w: f32,
    saved: sys::Settings,
    vp_h: f32,
    theme_touched: bool,
    /// Open title-bar menu (index into MENUS).
    menu: Option<usize>,
    menu_b: Vec<Rc<Cell<Bounds<Pixels>>>>,
    dialog: Option<Dialog>,
    /// Theme choice: None = follow the system.
    pref: Option<bool>,
    icon: Arc<Image>,
    last_title: String,
    purged: bool,
    blame_inline: bool,
    blame_gutter: bool,
    /// Diff tabs show the whole file (else only the changes, gaps expandable).
    diff_full: bool,
    bcard: Option<blame::Card>,
    bhover: Option<(usize, u64)>,
    bpos: Point<Pixels>,
    bseq: u64,
    bclose_seq: u64,
    bcard_hover: bool,
    bmsgs: std::collections::HashMap<String, String>,
    /// Tree right-click menu, inline name input, compare candidate, tree keyboard focus.
    tmenu: Option<TMenu>,
    tedit: Option<TEdit>,
    compare_sel: Option<PathBuf>,
    tree_focus: bool,
    /// Language picker (status bar): Some(filter text) while open; bounds of its button.
    lang_menu: Option<LineInput>,
    lang_b: Rc<Cell<Bounds<Pixels>>>,
    /// Quick switcher (tab list button / Ctrl+P).
    qs: Option<quick::Qs>,
    tab_scroll: ScrollHandle,
    tab_seen: Cell<(u64, usize)>,
    /// Characters of an IME composition currently shown in place (see ime.rs).
    ime_marked: usize,
}

const LINE_H: f32 = 20.0;
const PAD: f32 = 8.0;
const SIDEBAR_DEFAULT: f32 = 300.0;
const FONT_PX: f32 = 13.5;

/// Index of the first visible line (pending jump wins over the laid-out offset).
fn top_line(h: &UniformListScrollHandle) -> usize {
    let st = h.0.borrow();
    if let Some(d) = &st.deferred_scroll_to_item { return d.item_index; }
    let y: f32 = st.base_handle.offset().y.into();
    ((-y).max(0.0) / LINE_H) as usize
}

fn gutter_w(total: usize, cw: f32) -> f32 { (total.to_string().len().max(3) as f32) * cw + 28.0 }

impl Nib {
    fn new(target: Target, extras: Vec<PathBuf>, mode: ThemeMode, cx: &mut Context<Self>) -> Self {
        let root = match &target {
            Target::Folder(d) => Some(d.clone()),
            Target::File(f) => {
                let abs = clean(f.canonicalize().unwrap_or_else(|_| f.clone()));
                abs.parent().map(|p| p.to_path_buf())
            }
            Target::None => None,
        };
        let rows = root.as_ref().map(|r| fsys::read_dir(r, 0)).unwrap_or_default();
        let saved = sys::Settings::load();
        let mut s = Self {
            target: target.clone(), root, rows, selected: None, tree_scroll: UniformListScrollHandle::new(), hits_scroll: UniformListScrollHandle::new(),
            tabs: vec![], active: 0, mode, focus: cx.focus_handle(), goto: None, focused_once: false,
            sidebar_w: saved.sidebar, cols: saved.cols, col_menu: None, drag_sidebar: false, dragging: false,
            wv: Default::default(), mmd: Default::default(),
            panes: Default::default(), pui: Default::default(), cw: 0.0,
            find: Find {
                q: LineInput::default(), r: LineInput::default(), opts: Opts::default(), focus: FF::Q, replace: false,
                matches: Arc::new(vec![]), capped: false, cur: None, err: None, busy: false, gen: 0, select_next: false, pending_replace: false,
                hits: vec![], hit_files: 0, hit_capped: false, folder_busy: false, folder_done: false, cancel: Arc::new(AtomicBool::new(false)), scan_cancel: Arc::new(AtomicBool::new(false)), notice: None,
                inc: { let mut i = LineInput::default(); i.set(&saved.search_include); i.deselect(); i }, exc: { let mut i = LineInput::default(); i.set(&saved.search_exclude); i.deselect(); i },
                use_ignore: saved.search_use_ignore, show_filters: false,
                live: saved.search_live, live_gen: 0, collapsed: Default::default(), groups: vec![], frows: vec![],
                hit_re: None, hit_opts: Opts::default(), rep_busy: false, rep_notice: None, hits_gen: 0, hits_ver: 0, dlg_ver: 0, srcs: Default::default(), skipped_files: 0,
            },
            find_open: false, side_search: false, find_active: false, confirm: None, quit_confirm: false, conflict: None, tab_seq: 0,
            side_changes: false, gv: Default::default(), git_root: None, git_trust: None, git_op_err: None, changes: vec![], sel_dir: Default::default(), deco: Default::default(), dots: Default::default(), ch_coll: 0, crows: vec![], changes_scroll: UniformListScrollHandle::new(), git_busy: false, git_again: false, git_err: None, git_offered: false, sel_change: None,
            terms: Vec::new(), term_act: 0, term_open: false, term_focus: false, term_h: 260.0, term_drag: false, term_sel: false, term_seq: 0, tcw: 7.8, vp_w: 0.0,
            pref: saved.dark, saved: saved.clone(), vp_h: 0.0, theme_touched: false, menu: None, menu_b: (0..MENUS.len()).map(|_| Rc::new(Cell::new(Bounds::default()))).collect(), dialog: None,
            icon: Arc::new(Image::from_bytes(ImageFormat::Png, ICON_PNG.to_vec())), last_title: String::new(), purged: false,
            blame_inline: saved.blame_inline, blame_gutter: saved.blame_gutter, diff_full: saved.diff_full, bcard: None, bhover: None, bpos: Point::default(), bseq: 0, bclose_seq: 0, bcard_hover: false, bmsgs: Default::default(),
            tmenu: None, tedit: None, compare_sel: None, tree_focus: false, lang_menu: None, lang_b: Rc::new(Cell::new(Bounds::default())), qs: None, tab_scroll: ScrollHandle::new(), tab_seen: Cell::new((0, 0)), ime_marked: 0,
        };
        cx.on_app_quit(|this, _| { this.wv.shutdown(); this.term_kill_now(); this.save_settings(); async {} }).detach();
        std::thread::spawn(|| { webview::sweep_stale(&std::env::temp_dir()); });
        s.init_git();
        // Test hooks: `--goto=N` and `--script=cmd;cmd;...` (see run_cmd). A scripted run trusts its folder.
        #[cfg(feature = "testhooks")]
        let script: Vec<String> = {
            let mut script: Vec<String> = vec![];
            if let Some(n) = args_lossy().iter().find_map(|a| a.strip_prefix("--goto=").map(str::to_string)) { script.push(format!("goto:{n}")); }
            if let Some(sc) = args_lossy().iter().find_map(|a| a.strip_prefix("--script=").map(str::to_string)) { script.extend(sc.split(';').map(str::to_string)); }
            if !script.is_empty() { s.git_trust = Some(true); }
            script
        };
        s.refresh_git(cx);
        if let Target::File(f) = target { s.open_file(clean(f.canonicalize().unwrap_or(f)), cx); }
        for f in extras { s.open_file(clean(f.canonicalize().unwrap_or(f)), cx); }
        #[cfg(feature = "testhooks")]
        if !script.is_empty() {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
                for c in script {
                    let ms = this.update(cx, |t, cx| t.run_cmd(&c, cx)).ok().flatten().unwrap_or(120);
                    cx.background_executor().timer(std::time::Duration::from_millis(ms)).await;
                }
            }).detach();
        }
        s
    }

    // ---------------- tabs / files ----------------
    fn open_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.selected = Some(path.clone());
        if let Some(i) = self.tabs.iter().position(|t| t.path == path && t.diff.is_none() && !t.x.mirror) { self.activate(i, cx); return; }
        match views::route(&path, nib_sqlite::is_sqlite_file) {
            views::Route::Image => { self.open_image_tab(path, cx); return; }
            views::Route::Sqlite => { self.open_sqlite_tab(path, cx); return; }
            views::Route::Text => {}
        }
        let buf = Self::load_buf(&path, cx);
        let path2 = path.clone();
        let id = { self.tab_seq += 1; self.tab_seq };
        self.tabs.push(Tab {
            id, name: name_of(&path), path, buf, scroll: UniformListScrollHandle::new(), hscroll: 0.0, max_w: Rc::new(Cell::new(0.0)),
            sel: Sel::default(), goal: None, hint: None, hl: Rc::new(std::cell::RefCell::new(hl::Hl::new(&path2))), diff: None, blame: Default::default(), x: Default::default(),
        });
        if let Some(t) = self.tabs.last_mut() { structview::init_tab(t); }
        self.activate(self.tabs.len() - 1, cx);
    }

    /// Open `path` as a mapped viewer; files with a BOM / UTF-16 go straight to the rope so columns line up.
    fn load_buf(path: &std::path::Path, cx: &mut Context<Self>) -> Buf {
        match Doc::open(path) {
            Ok(d) => {
                let b = d.bytes();
                let bom = b.starts_with(&[0xEF, 0xBB, 0xBF]) || b.starts_with(&[0xFF, 0xFE]) || b.starts_with(&[0xFE, 0xFF]);
                if bom && d.size <= EDIT_LIMIT {
                    if let Ok(mut e) = Editor::from_bytes(b) { e.stamp = d.stamp; return Buf::Edit(e); }
                }
                let d = Arc::new(d);
                if !d.ready() {
                    let d2 = d.clone();
                    cx.spawn(async move |this, cx| {
                        let d3 = d2.clone();
                        cx.background_spawn(async move { d3.build() }).await;
                        this.update(cx, |_, cx| cx.notify()).ok();
                    }).detach();
                }
                Buf::Map(d)
            }
            Err(e) => Buf::Err(e),
        }
    }

    /// Save tab `i`. Ok(true) saved, Ok(false) the file changed on disk (caller asks), Err already reported in the tab hint.
    fn try_save(&mut self, i: usize, force: bool) -> Result<bool, ()> {
        let Some(t) = self.tabs.get_mut(i) else { return Ok(true) };
        if t.x.mirror { t.hint = Some("Read-only view: save from the other pane".into()); return Ok(true); }
        let Buf::Edit(ed) = &mut t.buf else { return Ok(true) };
        if !force && ed.changed_on_disk(&t.path) { return Ok(false); }
        match ed.save(&t.path) {
            Ok(()) => {
                let eol = if ed.crlf { "CRLF" } else { "LF" };
                t.hint = Some(if std::mem::take(&mut ed.mixed) { format!("Saved (mixed line endings were normalised to {eol})") } else { "Saved".into() });
                Ok(true)
            }
            Err(e) => { t.hint = Some(format!("Save failed: {e}")); Err(()) }
        }
    }

    pub(crate) fn tab_ix(&self, id: u64) -> Option<usize> { self.tabs.iter().position(|t| t.id == id) }
    fn tab_id(&self, i: usize) -> Option<u64> { self.tabs.get(i).map(|t| t.id) }

    /// Save then close tab `i`; keeps the tab open on failure or when the disk copy changed.
    fn save_and_close(&mut self, i: usize, cx: &mut Context<Self>) {
        self.confirm = None;
        match self.try_save(i, false) {
            Ok(true) => self.close_tab(i, cx),
            Ok(false) => { self.show_tab(i); self.conflict = self.tab_id(i).map(|id| (id, true)); cx.notify(); }
            Err(()) => { self.show_tab(i); cx.notify(); }
        }
    }

    fn reload_tab(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(path) = self.tabs.get(i).map(|t| t.path.clone()) else { return };
        let buf = Self::load_buf(&path, cx);
        if let Some(t) = self.tabs.get_mut(i) { t.buf = buf; t.sel = Sel::default(); t.goal = None; t.hint = Some("Reloaded: the file changed on disk".into()); }
        if self.find_open { self.research(false, cx); }
        cx.notify();
    }

    /// Reload clean tabs whose file changed on disk; flag dirty ones.
    fn check_external(&mut self, cx: &mut Context<Self>) {
        for i in 0..self.tabs.len() {
            let t = &mut self.tabs[i];
            if t.diff.is_some() || t.x.mirror { continue; }
            let Buf::Edit(ed) = &t.buf else { continue };
            if !ed.changed_on_disk(&t.path) { continue; }
            if ed.dirty() { t.hint = Some("File changed on disk; saving will ask what to do".into()); cx.notify(); } else { self.reload_tab(i, cx); }
        }
    }

    /// Window close request: ask first when any tab has unsaved edits.
    fn should_close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.tabs.iter().any(|t| matches!(&t.buf, Buf::Edit(e) if e.dirty())) { self.quit_confirm = true; cx.notify(); false } else { true }
    }

    /// Quit request that must ask about unsaved tabs first: Cmd+Q and (macOS) Dock / logout Quit.
    #[cfg(target_os = "macos")]
    fn request_quit(&mut self, cx: &mut Context<Self>) { if self.should_close(cx) { cx.quit(); } }

    fn quit_save_all(&mut self, cx: &mut Context<Self>) {
        self.quit_confirm = false;
        for i in 0..self.tabs.len() {
            if !matches!(&self.tabs[i].buf, Buf::Edit(e) if e.dirty()) { continue; }
            match self.try_save(i, false) {
                Ok(true) => {}
                Ok(false) => { self.show_tab(i); self.conflict = self.tab_id(i).map(|id| (id, false)); cx.notify(); return; }
                Err(()) => { self.show_tab(i); cx.notify(); return; }
            }
        }
        cx.quit();
    }

    fn activate(&mut self, i: usize, cx: &mut Context<Self>) {
        self.show_tab(i);
        self.blame_dismiss();
        if self.tabs.get(i).is_some_and(|t| t.blame.data.is_none() && t.blame.skip.is_none()) { self.blame_touch(0, false, cx); }
        self.find.matches = Arc::new(vec![]);
        self.find.cur = None;
        if self.find_open { self.research(false, cx); }
        cx.notify();
    }

    fn request_close(&mut self, i: usize, cx: &mut Context<Self>) {
        let dirty = matches!(self.tabs.get(i).map(|t| &t.buf), Some(Buf::Edit(e)) if e.dirty());
        if dirty { self.confirm = self.tab_id(i); cx.notify(); } else { self.close_tab(i, cx); }
    }

    fn close_tab(&mut self, i: usize, cx: &mut Context<Self>) {
        let gone = self.tab_id(i);
        let gone_path = self.tabs.get(i).filter(|t| !t.x.mirror && t.diff.is_none()).map(|t| t.path.clone());
        if let Some(id) = gone { self.panes.remove(id); }
        if i < self.tabs.len() { self.tabs.remove(i); }
        if let Some(pth) = gone_path { self.promote_mirror(&pth); }
        self.sync_active();
        if self.confirm == gone { self.confirm = None; }
        if self.conflict.is_some_and(|(id, _)| Some(id) == gone) { self.conflict = None; }
        self.find.matches = Arc::new(vec![]);
        if self.find_open { self.research(false, cx); }
        cx.notify();
    }

    /// Re-read the tree keeping expanded folders (and refresh git decorations).
    fn refresh_tree(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        self.tedit_cancel();
        let open: std::collections::HashSet<PathBuf> = self.rows.iter().filter(|r| r.expanded).map(|r| r.path.clone()).collect();
        let mut out = fsys::read_dir(&root, 0);
        let mut i = 0;
        while i < out.len() {
            if out[i].is_dir && open.contains(&out[i].path) {
                let kids = fsys::read_dir(&out[i].path, out[i].depth + 1);
                out[i].expanded = true;
                out.splice(i + 1..i + 1, kids);
            }
            i += 1;
        }
        self.rows = out;
        self.refresh_git(cx);
        cx.notify();
    }

    fn collapse_all(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        self.tedit_cancel();
        self.rows = fsys::read_dir(&root, 0);
        cx.notify();
    }

    fn toggle_dir(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.tedit.as_ref().is_some_and(|e| matches!(e.kind, EditKind::New { .. })) { return self.toggle_dir_after_cancel(ix, cx); }
        let Some(row) = self.rows.get(ix).cloned() else { return };
        if row.expanded {
            let end = self.rows[ix + 1..].iter().position(|r| r.depth <= row.depth).map(|n| ix + 1 + n).unwrap_or(self.rows.len());
            self.rows.drain(ix + 1..end);
            self.rows[ix].expanded = false;
        } else {
            let kids = fsys::read_dir(&row.path, row.depth + 1);
            self.rows.splice(ix + 1..ix + 1, kids);
            self.rows[ix].expanded = true;
        }
        cx.notify();
    }

    /// The placeholder row shifts indexes: drop the pending input, then toggle the same folder.
    fn toggle_dir_after_cancel(&mut self, ix: usize, cx: &mut Context<Self>) {
        let path = self.rows.get(ix).map(|r| r.path.clone());
        self.tedit_cancel();
        if let Some(i) = path.and_then(|p| self.rows.iter().position(|r| r.path == p)) { self.toggle_dir(i, cx); }
    }

    fn tab(&self) -> Option<&Tab> { self.tabs.get(self.active) }

    // ---------------- cursor / scrolling ----------------
    fn goto_line(&mut self, n: usize, cx: &mut Context<Self>) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            let ix = n.saturating_sub(1).min(t.buf.line_count().saturating_sub(1));
            t.scroll.scroll_to_item_strict(ix, ScrollStrategy::Center);
            t.sel = Sel::at(Pos { line: ix, col: 0 });
        }
        cx.notify();
    }

    fn view_lines(&self) -> usize {
        let b = self.tb();
        (((f32::from(b.size.height) - PAD) / LINE_H).floor() as usize).max(2)
    }

    /// Scroll just enough to bring `pos` into view (both axes).
    fn reveal(&mut self, pos: Pos) {
        let b = self.tb();
        let (cw, vis, bw) = (self.cw, self.view_lines(), self.blame_w());
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let top = top_line(&t.scroll);
        if pos.line < top { t.scroll.scroll_to_item_strict(pos.line, ScrollStrategy::Top); }
        else if pos.line + 1 >= top + vis { t.scroll.scroll_to_item_strict((pos.line + 2).saturating_sub(vis), ScrollStrategy::Top); }
        let text = t.buf.line_text(pos.line);
        let x = disp_col(&text, pos.col) as f32 * cw;
        let view = (f32::from(b.size.width) - bw - gutter_w(t.buf.line_count(), cw) - 24.0).max(40.0);
        if x < t.hscroll { t.hscroll = (x - 40.0).max(0.0); } else if x + cw > t.hscroll + view { t.hscroll = x + cw - view + 40.0; }
        t.max_w.set(t.max_w.get().max(x + cw));
    }

    fn pos_at(&self, p: Point<Pixels>) -> Option<Pos> {
        let b = self.tb();
        let t = self.tab()?;
        let total = t.buf.line_count();
        if total == 0 { return None; }
        let off: f32 = t.scroll.0.borrow().base_handle.offset().y.into();
        let y = f32::from(p.y - b.origin.y) - PAD - off;
        let line = ((y / LINE_H).floor().max(0.0) as usize).min(total - 1);
        let x = f32::from(p.x - b.origin.x) - self.blame_w() - gutter_w(total, self.cw) + t.hscroll;
        let text = t.buf.line_text(line);
        Some(Pos { line, col: col_at(&text, (x / self.cw).max(0.0)) })
    }

    fn set_head(&mut self, np: Pos, extend: bool, keep_goal: bool, cx: &mut Context<Self>) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            if extend { t.sel.head = np; } else { t.sel = Sel::at(np); }
            if !keep_goal { t.goal = None; }
        }
        self.reveal(np);
        cx.notify();
    }

    fn move_key(&mut self, key: &str, ctrl: bool, shift: bool, cx: &mut Context<Self>) {
        let vis = self.view_lines();
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let sel = t.sel;
        let head = sel.head;
        let last = t.buf.line_count().saturating_sub(1);
        let (a, b) = sel.range();
        let mut keep_goal = false;
        let np = match key {
            "left" if !shift && !sel.is_empty() => a,
            "right" if !shift && !sel.is_empty() => b,
            "left" => {
                if ctrl { let text = t.buf.line_full(head.line); if head.col == 0 && head.line > 0 { Pos { line: head.line - 1, col: t.buf.line_len(head.line - 1) } } else { Pos { line: head.line, col: buf::word_left(&text, head.col) } } }
                else if head.col > 0 { Pos { line: head.line, col: head.col - 1 } }
                else if head.line > 0 { Pos { line: head.line - 1, col: t.buf.line_len(head.line - 1) } } else { head }
            }
            "right" => {
                let len = t.buf.line_len(head.line);
                if ctrl { let text = t.buf.line_full(head.line); if head.col >= len && head.line < last { Pos { line: head.line + 1, col: 0 } } else { Pos { line: head.line, col: buf::word_right(&text, head.col) } } }
                else if head.col < len { Pos { line: head.line, col: head.col + 1 } }
                else if head.line < last { Pos { line: head.line + 1, col: 0 } } else { head }
            }
            "up" | "down" | "pageup" | "pagedown" => {
                let step = if key.starts_with("page") { vis.saturating_sub(1).max(1) } else { 1 };
                let nl = if key == "up" || key == "pageup" { head.line.saturating_sub(step) } else { (head.line + step).min(last) };
                let goal = t.goal.unwrap_or_else(|| disp_col(&t.buf.line_text(head.line), head.col) as f32);
                t.goal = Some(goal);
                keep_goal = true;
                let text = t.buf.line_text(nl);
                if (key == "up" || key == "pageup") && head.line == 0 { Pos { line: 0, col: 0 } }
                else if (key == "down" || key == "pagedown") && head.line == last { Pos { line: last, col: t.buf.line_len(last) } }
                else { Pos { line: nl, col: col_at(&text, goal) } }
            }
            "home" if ctrl => Pos::default(),
            "end" if ctrl => t.buf.last_pos(),
            "home" => {
                let text = t.buf.line_text(head.line);
                let first = text.chars().take_while(|c| *c == ' ' || *c == '\t').count();
                Pos { line: head.line, col: if head.col == first { 0 } else { first } }
            }
            "end" => Pos { line: head.line, col: t.buf.line_len(head.line) },
            _ => return,
        };
        self.set_head(np, shift, keep_goal, cx);
    }

    // ---------------- editing ----------------
    /// Make the active tab editable (rope). False + status hint when it must stay read-only.
    fn ensure_edit(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(t) = self.tabs.get_mut(self.active) else { return false };
        if t.x.mirror { t.hint = Some("Read-only view: edit this file in its other pane".into()); cx.notify(); return false; }
        let d = match &t.buf { Buf::Edit(_) => return true, Buf::Err(_) => return false, Buf::Map(d) => d.clone() };
        if d.size > EDIT_LIMIT { t.hint = Some("Read-only: file is larger than 64 MB (view and copy only)".into()); cx.notify(); return false; }
        match Editor::from_bytes(d.bytes()) {
            Ok(mut e) => { e.stamp = d.stamp; t.buf = Buf::Edit(e); t.hint = None; true }
            Err(m) => { t.hint = Some(format!("Read-only: {m}")); cx.notify(); false }
        }
    }

    /// Run an edit on the active rope; `f` gets the selection as char indices and returns the new one.
    fn edit(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Editor, (usize, usize)) -> (usize, usize)) {
        let was_map = matches!(self.tab().map(|t| &t.buf), Some(Buf::Map(_)));
        if !self.ensure_edit(cx) { return; }
        let head;
        {
            let Some(t) = self.tabs.get_mut(self.active) else { return };
            let Buf::Edit(ed) = &mut t.buf else { return };
            let s = (ed.idx(t.sel.anchor), ed.idx(t.sel.head));
            let (a, h) = f(ed, s);
            let (a, h) = ed.after_idx((a, h));
            t.sel = Sel { anchor: ed.pos(a), head: ed.pos(h) };
            t.goal = None;
            t.hint = None;
            head = t.sel.head;
        }
        self.reveal(head);
        if self.find_open { self.research(false, cx); }
        let _ = was_map;
        self.blame_dismiss();
        self.blame_touch(400, true, cx);
        cx.notify();
    }

    fn insert_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = text.replace("\r\n", "\n");
        let single = text.chars().count() == 1 && text != "\n";
        self.edit(cx, move |ed, (a, h)| {
            let (s, e) = (a.min(h), a.max(h));
            let end = ed.replace(s, e, &text, (a, h), single && s == e);
            (end, end)
        });
    }

    fn newline(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self.tab() else { return };
        let (s, _) = t.sel.range();
        let text = t.buf.line_text(s.line);
        let indent: String = text.chars().take(s.col).take_while(|c| *c == ' ' || *c == '\t').collect();
        self.insert_text(&format!("\n{indent}"), cx);
    }

    fn tab_key(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self.tab() else { return };
        let (s, _) = t.sel.range();
        let text = t.buf.line_text(s.line);
        let n = TAB - disp_col(&text, s.col) % TAB;
        self.insert_text(&" ".repeat(n), cx);
    }

    fn delete(&mut self, back: bool, word: bool, cx: &mut Context<Self>) {
        if !self.ensure_edit(cx) { return; }
        let Some(t) = self.tab() else { return };
        // Word extent computed from the line text before the edit.
        let head = t.sel.head;
        let text = t.buf.line_full(head.line);
        let len = text.chars().count();
        let wcol = if back { buf::word_left(&text, head.col) } else { buf::word_right(&text, head.col) };
        self.edit(cx, move |ed, (a, h)| {
            if a != h { let (s, e) = (a.min(h), a.max(h)); ed.replace(s, e, "", (a, h), false); return (s, s); }
            let line_start = h - head.col.min(h);
            let (s, e) = if back {
                if h == 0 { return (0, 0); }
                if word && head.col > 0 && wcol < head.col { (line_start + wcol, h) } else { (h - 1, h) }
            } else {
                if h >= ed.rope.len_chars() { return (h, h); }
                if word && head.col < len && wcol > head.col { (h, line_start + wcol) } else { (h, h + 1) }
            };
            ed.replace(s, e, "", (a, h), false);
            (s, s)
        });
    }

    fn selection_text(&self) -> Option<String> {
        let t = self.tab()?;
        if t.sel.is_empty() { return None; }
        let (a, b) = t.sel.range();
        t.buf.text_range(a, b)
    }

    fn copy(&mut self, cut: bool, cx: &mut Context<Self>) {
        match self.selection_text() {
            Some(s) => {
                cx.write_to_clipboard(ClipboardItem::new_string(s));
                if cut { self.delete(true, false, cx); }
            }
            None => {
                if self.tab().map(|t| !t.sel.is_empty()).unwrap_or(false) {
                    if let Some(t) = self.tabs.get_mut(self.active) { t.hint = Some("Selection too large to copy (limit 128 MB)".into()); }
                    cx.notify();
                }
            }
        }
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        if let Some(s) = cx.read_from_clipboard().and_then(|c| c.text()) { self.insert_text(&s, cx); }
    }

    fn undo(&mut self, redo: bool, cx: &mut Context<Self>) {
        let head;
        {
            let Some(t) = self.tabs.get_mut(self.active) else { return };
            if t.x.mirror { return; }
            let Buf::Edit(ed) = &mut t.buf else { return };
            let Some((a, h)) = (if redo { ed.redo() } else { ed.undo() }) else { return };
            let (a, h) = ed.after_idx((a, h));
            t.sel = Sel { anchor: ed.pos(a), head: ed.pos(h) };
            head = t.sel.head;
        }
        self.reveal(head);
        if self.find_open { self.research(false, cx); }
        self.blame_touch(400, true, cx);
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let i = self.active;
        if self.try_save(i, false) == Ok(false) { self.conflict = self.tab_id(i).map(|id| (id, false)); }
        self.blame_touch(150, true, cx);
        cx.notify();
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        if let Some(t) = self.tabs.get_mut(self.active) { let l = t.buf.last_pos(); t.sel = Sel { anchor: Pos::default(), head: l }; }
        cx.notify();
    }

    // ---------------- search ----------------
    fn open_find(&mut self, replace: bool, cx: &mut Context<Self>) {
        // Prefill from a single-line selection.
        if let Some(s) = self.selection_text() { if !s.contains('\n') && s.len() < 200 && !s.is_empty() { self.find.q.set(&s); } }
        self.find_open = true;
        self.find.replace = replace || self.find.replace && replace;
        self.find.focus = FF::Q;
        self.find_active = true;
        self.research(true, cx);
        cx.notify();
    }

    /// Re-run the in-file search in the background (parallel over the mapped bytes).
    fn research(&mut self, select: bool, cx: &mut Context<Self>) {
        self.find.gen += 1;
        let gen = self.find.gen;
        // Stop the previous scan (it would only waste CPU / memory) and start a fresh cancel flag.
        self.find.scan_cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.find.scan_cancel = cancel.clone();
        if select { self.find.select_next = true; }
        let re = match search::build(&self.find.q.text, &self.find.opts) {
            Ok(r) => { self.find.err = None; r }
            Err(e) => { self.find.err = if e.is_empty() { None } else { Some(e) }; self.find.matches = Arc::new(vec![]); self.find.cur = None; self.find.busy = false; cx.notify(); return; }
        };
        let Some(snap) = self.tab().and_then(|t| t.buf.snap()) else { return };
        self.find.busy = true;
        cx.spawn(async move |this, cx| {
            // ~100 ms debounce: fast typing only scans for the last pattern.
            cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
            if cancel.load(Ordering::Relaxed) { return; }
            let c2 = cancel.clone();
            let res = cx.background_spawn(async move {
                match snap {
                    Snap::Map(d) => search::find_all(&re, d.bytes(), &c2),
                    Snap::Rope(r) => { let s = r.to_string(); search::find_all(&re, s.as_bytes(), &c2) }
                }
            }).await;
            if cancel.load(Ordering::Relaxed) { return; }
            this.update(cx, |t, cx| t.apply_matches(gen, res, cx)).ok();
        }).detach();
        cx.notify();
    }

    fn apply_matches(&mut self, gen: u64, res: (Vec<(u64, u64)>, bool), cx: &mut Context<Self>) {
        if gen != self.find.gen { return; }
        self.find.matches = Arc::new(res.0);
        self.find.capped = res.1;
        self.find.busy = false;
        self.find.cur = None;
        if !self.find.matches.is_empty() {
            if let Some(t) = self.tab() {
                let from = t.buf.pos_to_byte(t.sel.range().0) as u64;
                let i = self.find.matches.partition_point(|m| m.0 < from);
                self.find.cur = Some(if i >= self.find.matches.len() { 0 } else { i });
            }
        }
        if self.find.select_next {
            self.find.select_next = false;
            if let Some(i) = self.find.cur { self.select_match(i, cx); }
        }
        if self.find.pending_replace { self.find.pending_replace = false; self.replace_current(cx); }
        cx.notify();
    }

    fn select_match(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(m) = self.find.matches.get(i).copied() else { return };
        let vis = self.view_lines();
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let (a, b) = (t.buf.byte_to_pos(m.0 as usize), t.buf.byte_to_pos(m.1 as usize));
        t.sel = Sel { anchor: a, head: b };
        t.goal = None;
        let top = top_line(&t.scroll);
        if a.line < top || a.line + 1 >= top + vis { t.scroll.scroll_to_item_strict(a.line, ScrollStrategy::Center); }
        self.find.cur = Some(i);
        self.reveal(b);
        // keep the match start visible for long lines
        cx.notify();
    }

    fn find_step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let n = self.find.matches.len();
        if n == 0 { return; }
        let Some(t) = self.tab() else { return };
        let (a, b) = t.sel.range();
        let (sa, sb) = (t.buf.pos_to_byte(a) as u64, t.buf.pos_to_byte(b) as u64);
        let ms = &self.find.matches;
        let i = if forward {
            let k = ms.partition_point(|m| m.0 < sb.max(if sa == sb { sa } else { sb }));
            let k = if sa != sb { ms.partition_point(|m| m.0 < sb) } else { k };
            if k >= n { 0 } else { k }
        } else {
            let k = ms.partition_point(|m| m.0 < sa);
            if k == 0 { n - 1 } else { k - 1 }
        };
        self.select_match(i, cx);
    }

    fn replace_current(&mut self, cx: &mut Context<Self>) {
        if self.find.busy { return; }
        let converted = matches!(self.tab().map(|t| &t.buf), Some(Buf::Map(_)));
        if !self.ensure_edit(cx) { return; }
        if converted { self.find.pending_replace = true; self.research(false, cx); return; }
        let Ok(re) = search::build(&self.find.q.text, &self.find.opts) else { return };
        let Some(t) = self.tab() else { return };
        let (a, b) = t.sel.range();
        let (sa, sb) = (t.buf.pos_to_byte(a) as u64, t.buf.pos_to_byte(b) as u64);
        if !self.find.matches.iter().any(|m| m.0 == sa && m.1 == sb) { self.find_step(true, cx); return; }
        let (rep, opts) = (self.find.r.text.clone(), self.find.opts);
        self.edit(cx, move |ed, (x, y)| {
            let (s, e) = (x.min(y), x.max(y));
            let text = ed.slice(s, e);
            let r = search::replacement(&re, text.as_bytes(), &rep, &opts);
            let end = ed.replace(s, e, &r, (x, y), false);
            (end, end)
        });
        self.research(true, cx);
    }

    fn replace_all(&mut self, cx: &mut Context<Self>) {
        if !self.ensure_edit(cx) { return; }
        let Ok(re) = search::build(&self.find.q.text, &self.find.opts) else { return };
        let (rep, opts) = (self.find.r.text.clone(), self.find.opts);
        let mut count = 0;
        self.edit(cx, |ed, (a, h)| {
            let text = ed.rope.to_string();
            let (new, n) = search::replace_all(&re, &text, &rep, &opts);
            count = n;
            if n > 0 { ed.replace_whole(&text, &new, (a, h)); }
            (0, 0)
        });
        self.find.notice = Some(format!("Replaced {count} occurrence{}", if count == 1 { "" } else { "s" }));
        self.research(false, cx);
    }

    fn filters(&self) -> search::Filters {
        search::Filters { include: self.find.inc.text.clone(), exclude: self.find.exc.text.clone(), use_ignore: self.find.use_ignore }
    }

    fn folder_search(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        self.find.live_gen += 1;
        let gen = self.find.live_gen;
        self.find.cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.find.cancel = cancel.clone();
        let re = match search::build(&self.find.q.text, &self.find.opts) {
            Ok(r) => { self.find.err = None; r }
            Err(e) => { self.find.err = if e.is_empty() { None } else { Some(e) }; cx.notify(); return; }
        };
        let filters = self.filters();
        if filters.validate().is_some() { self.find.show_filters = true; cx.notify(); return; }
        self.find.folder_busy = true;
        self.find.folder_done = false;
        let opts = self.find.opts;
        let snaps = self.tab_snaps();
        cx.spawn(async move |this, cx| {
            let c2 = cancel.clone();
            let re2 = re.clone();
            let (res, hits, srcs) = cx.background_spawn(async move {
                let mut res = search::search_folder_f(&root, &re, &filters, &c2);
                let (hits, srcs) = search::overlay(std::mem::take(&mut res.hits), &snaps, &re);
                (res, hits, srcs)
            }).await;
            this.update(cx, |t, cx| {
                if cancel.load(Ordering::Relaxed) { return; }
                t.find.hits = hits; t.find.srcs = srcs; t.find.hits_gen = gen; t.find.hits_ver += 1; t.find.skipped_files = res.skipped;
                t.find.hit_files = res.files; t.find.hit_capped = res.capped;
                t.find.hit_re = Some(re2); t.find.hit_opts = opts;
                t.find.folder_busy = false; t.find.folder_done = true;
                t.rebuild_frows();
                t.find.hit_files = t.find.groups.len();
                cx.notify();
            }).ok();
        }).detach();
        cx.notify();
    }

    /// Regroup the hits by file and flatten them into list rows (after new results or a fold change).
    fn rebuild_frows(&mut self) {
        let f = &mut self.find;
        f.groups = search::group_hits(&f.hits);
        f.frows = search::flatten_rows(&f.groups, &f.collapsed);
    }

    /// Snapshots of the open file tabs (rope clones, cheap) for the background scan: files open in an editable tab take
    /// their hits from the buffer, so unsaved edits are searched and replaced against the buffer, not the stale disk text.
    fn tab_snaps(&self) -> Vec<search::TabSnap> {
        self.tabs.iter().filter(|t| !t.x.mirror && t.diff.is_none()).filter_map(|t| match &t.buf {
            Buf::Edit(ed) => Some(search::TabSnap { path: t.path.clone(), id: t.id, snap: search::Snap::Edit(ed.version, ed.rope.clone()) }),
            Buf::Map(_) => Some(search::TabSnap { path: t.path.clone(), id: t.id, snap: search::Snap::Map }),
            Buf::Err(_) => None,
        }).collect()
    }

    /// State of the open tab on `path` right now, for `search::src_ok`.
    fn tab_now(&self, path: &std::path::Path) -> search::TabNow {
        match self.tabs.iter().find(|t| !t.x.mirror && t.diff.is_none() && t.path == path) {
            None => search::TabNow::None,
            Some(t) => match &t.buf { Buf::Map(_) => search::TabNow::Map(t.id), Buf::Edit(e) => search::TabNow::Edit(t.id, e.version), Buf::Err(_) => search::TabNow::Other },
        }
    }

    /// The listed hits belong to the last finished search and nothing is running or pending: only then they may be replaced.
    fn hits_current(&self) -> bool {
        !self.find.folder_busy && !self.find.rep_busy && self.find.hits_gen == self.find.live_gen
    }

    fn scope_range(&self, scope: RScope) -> std::ops::Range<usize> {
        match scope {
            RScope::All => 0..self.find.hits.len(),
            RScope::File(gi) => self.find.groups.get(gi).map(|g| g.start..g.start + g.len).unwrap_or(0..0),
            RScope::One(hi) => if hi < self.find.hits.len() { hi..hi + 1 } else { 0..0 },
        }
    }

    /// Remove hits from the result list (nothing on disk changes); a new search brings them back.
    fn dismiss_hits(&mut self, scope: RScope, cx: &mut Context<Self>) {
        let r = self.scope_range(scope);
        if r.is_empty() { return; }
        self.find.hits.drain(r);
        self.find.hits_ver += 1;
        self.rebuild_frows();
        self.find.hit_files = self.find.groups.len();
        cx.notify();
    }

    /// Top "Replace all": ask first, with the counts.
    fn ask_replace_all(&mut self, cx: &mut Context<Self>) {
        if !self.hits_current() || self.find.hit_re.is_none() || self.find.hits.is_empty() { return; }
        let tabs = self.find.groups.iter().filter(|g| self.tabs.iter().any(|t| !t.x.mirror && t.diff.is_none() && t.path == g.path)).count();
        self.find.dlg_ver = self.find.hits_ver;
        self.dialog = Some(Dialog::ReplaceAll(self.find.hits.len(), self.find.groups.len(), tabs));
        cx.notify();
    }

    /// OK in the "Replace all" dialog: only when the list is still the one the dialog counted (live search may have swapped it).
    fn confirm_replace_all(&mut self, cx: &mut Context<Self>) {
        if self.find.dlg_ver != self.find.hits_ver || !self.hits_current() {
            self.find.rep_notice = Some("The results changed while the dialog was open; nothing was replaced. Check the list and try again.".into());
            cx.notify();
            return;
        }
        self.replace_hits(RScope::All, cx);
    }

    /// Replace the hits of `scope` with the replacement text. Every hit is verified against the current bytes first
    /// (changed ones are skipped and reported). Files open in a tab are edited in the tab buffer (one undo step per file,
    /// tab marked modified, not saved); the others are rewritten atomically in their own encoding and line endings.
    /// Afterwards the search runs again.
    fn replace_hits(&mut self, scope: RScope, cx: &mut Context<Self>) {
        if !self.hits_current() { return; }
        let Some(re) = self.find.hit_re.clone() else { return };
        let (rep, o) = (self.find.r.text.clone(), self.find.hit_opts);
        let r = self.scope_range(scope);
        if r.is_empty() { return; }
        let mut jobs: Vec<(PathBuf, Vec<Hit>)> = vec![];
        for h in &self.find.hits[r] {
            match jobs.last_mut() { Some((p, v)) if *p == h.path => v.push(h.clone()), _ => jobs.push((h.path.clone(), vec![h.clone()])) }
        }
        let (mut applied, mut skipped, mut files, mut tabs) = (0usize, 0usize, 0usize, 0usize);
        let mut errs: Vec<String> = vec![];
        let mut disk: Vec<(PathBuf, Vec<(u64, usize)>)> = vec![];
        for (path, hs) in jobs {
            // Hits are tied to what they were found in: skip the file when its tab was opened, edited or closed since the search.
            let src = self.find.srcs.get(&path).copied();
            if !src.is_some_and(|s| search::src_ok(s, self.tab_now(&path))) {
                skipped += hs.len();
                errs.push(format!("{}: the file or its tab changed since the search, skipped", name_of(&path)));
                continue;
            }
            let ti = self.tabs.iter().position(|t| !t.x.mirror && t.diff.is_none() && t.path == path);
            match ti {
                Some(i) => match self.replace_in_tab(i, &hs, &re, &rep, &o) {
                    Some((a, s)) => { applied += a; skipped += s; if a > 0 { files += 1; tabs += 1; } }
                    None => { skipped += hs.len(); errs.push(format!("{}: the open tab cannot be edited (read-only or too large)", name_of(&path))); }
                },
                None => disk.push((path, hs.iter().map(|h| (h.start, h.mlen)).collect())),
            }
        }
        self.find.rep_busy = true;
        self.find.live_gen += 1; // the listed hits are stale from now on
        self.find.rep_notice = Some("Replacing…".into());
        cx.spawn(async move |this, cx| {
            let out = cx.background_spawn(async move {
                let (mut a, mut sk, mut f) = (0usize, 0usize, 0usize);
                let mut errs: Vec<String> = vec![];
                for (path, hs) in disk {
                    let before = buf::stamp_of(&path);
                    let data = match std::fs::read(&path) { Ok(d) => d, Err(e) => { errs.push(format!("{}: {e}", name_of(&path))); sk += hs.len(); continue } };
                    let r = search::apply_replace(&data, &hs, &re, &rep, &o);
                    sk += r.skipped;
                    if r.applied == 0 { continue; }
                    if buf::stamp_of(&path) != before { errs.push(format!("{}: changed while replacing, left untouched", name_of(&path))); sk += r.applied; continue; }
                    match buf::atomic_write_bytes(&path, &r.bytes) {
                        Ok(()) => { a += r.applied; f += 1; }
                        Err(e) => { errs.push(format!("{}: {e}", name_of(&path))); sk += r.applied; }
                    }
                }
                (a, sk, f, errs)
            }).await;
            this.update(cx, |t, cx| {
                applied += out.0; skipped += out.1; files += out.2; errs.extend(out.3);
                let mut m = format!("Replaced {applied} match{} in {files} file{}", if applied == 1 { "" } else { "es" }, if files == 1 { "" } else { "s" });
                if tabs > 0 { m += &format!("; {tabs} open tab{} edited, not saved", if tabs == 1 { "" } else { "s" }); }
                if skipped > 0 { m += &format!("; {skipped} skipped (changed since the search or not editable)"); }
                if let Some(e) = errs.first() { m += &format!("; {e}"); }
                t.find.rep_notice = Some(m);
                t.find.rep_busy = false;
                t.folder_search(cx);
                cx.notify();
            }).ok();
        }).detach();
        cx.notify();
    }

    /// Replace the hits `hs` (all of one file) inside open tab `i`. Some((applied, skipped)); None when the tab cannot be edited.
    fn replace_in_tab(&mut self, i: usize, hs: &[Hit], re: &regex::bytes::Regex, rep: &str, o: &Opts) -> Option<(usize, usize)> {
        let t = self.tabs.get_mut(i)?;
        let mut from_disk_bytes = false;
        if let Buf::Map(d) = &t.buf {
            if d.size > EDIT_LIMIT { return None; }
            let mut e = Editor::from_bytes(d.bytes()).ok()?;
            e.stamp = d.stamp;
            t.buf = Buf::Edit(e);
            from_disk_bytes = true;
        }
        let Buf::Edit(ed) = &mut t.buf else { return None };
        let text = ed.rope.to_string();
        // Hits found on the disk copy count the BOM as a char of line 0; the rope has no BOM.
        let bom = from_disk_bytes && ed.enc == buf::Enc::Utf8Bom;
        let lc: Vec<(usize, usize)> = hs.iter().map(|h| (h.line, if bom && h.line == 0 { h.col.saturating_sub(1) } else { h.col })).collect();
        let offs = search::line_col_to_byte(&text, &lc);
        let mut valid = vec![];
        let mut skipped = 0;
        for (h, b) in hs.iter().zip(offs) { match b { Some(b) => valid.push((b as u64, h.mlen)), None => skipped += 1 } }
        let r = search::apply_replace(text.as_bytes(), &valid, re, rep, o);
        skipped += r.skipped;
        if r.applied > 0 {
            let Ok(new) = String::from_utf8(r.bytes) else { return Some((0, skipped + r.applied)) };
            let sel = (ed.idx(t.sel.anchor), ed.idx(t.sel.head));
            ed.replace_whole(&text, &new, sel);
            let (a, h) = ed.after_idx(sel);
            t.sel = Sel { anchor: ed.pos(a), head: ed.pos(h) };
            t.goal = None;
            t.hint = None;
        }
        Some((r.applied, skipped))
    }

    fn toggle_group(&mut self, gi: usize, cx: &mut Context<Self>) {
        let Some(g) = self.find.groups.get(gi) else { return };
        let rel = g.rel.clone();
        if !self.find.collapsed.remove(&rel) { self.find.collapsed.insert(rel); }
        self.rebuild_frows();
        cx.notify();
    }

    /// The query, a filter or an option changed in the folder search: with live search on, run it after 300 ms of quiet
    /// (an empty query just clears the list); with Enter mode on, nothing runs until Enter.
    fn folder_live_changed(&mut self, cx: &mut Context<Self>) {
        if !self.find.live { return; }
        self.find.live_gen += 1;
        let g = self.find.live_gen;
        if self.find.q.text.is_empty() {
            self.find.cancel.store(true, Ordering::Relaxed);
            self.find.hits.clear(); self.find.hits_ver += 1; self.find.hit_files = 0; self.find.hit_capped = false;
            self.find.folder_busy = false; self.find.folder_done = false; self.find.err = None;
            self.rebuild_frows();
            cx.notify();
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
            this.update(cx, |t, cx| { if t.find.live_gen == g && t.side_search { t.folder_search(cx); } }).ok();
        }).detach();
    }

    fn set_live(&mut self, on: bool, cx: &mut Context<Self>) {
        self.find.live = on;
        self.save_settings();
        if on { self.folder_live_changed(cx); } else {
            let cur = self.hits_current();
            self.find.live_gen += 1; // drops a pending debounce
            if cur { self.find.hits_gen = self.find.live_gen; }
        }
        cx.notify();
    }

    fn open_hit(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(h) = self.find.hits.get(i) else { return };
        let (path, line, col, mlen) = (h.path.clone(), h.line, h.col, h.mlen);
        self.open_file(path, cx);
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.sel = Sel { anchor: Pos { line, col }, head: Pos { line, col: col + mlen } };
            t.scroll.scroll_to_item_strict(line, ScrollStrategy::Center);
        }
        self.find_active = false;
        cx.notify();
    }

    // ---------------- keys ----------------
    fn find_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let key = k.key.as_str();
        let ctrl = if cfg!(target_os = "macos") { k.modifiers.platform } else { k.modifiers.control };
        let (shift, alt) = (k.modifiers.shift, k.modifiers.alt);
        let folder = self.side_search && !self.find_open;
        if alt {
            match key {
                "c" => { self.find.opts.case ^= true; self.opts_changed(cx); return; }
                "w" => { self.find.opts.word ^= true; self.opts_changed(cx); return; }
                "r" => { self.find.opts.regex ^= true; self.opts_changed(cx); return; }
                "p" => { self.find.opts.preserve ^= true; cx.notify(); return; }
                _ => {}
            }
        }
        match key {
            "escape" => { if self.find_open { self.find_open = false; } else { self.side_search = false; } self.find_active = false; cx.notify(); return; }
            "enter" => {
                if folder { self.folder_search(cx); }
                else if self.find.focus == FF::R && ctrl { self.replace_all(cx); }
                else if self.find.focus == FF::R { self.replace_current(cx); }
                else { self.find_step(!shift, cx); }
                return;
            }
            "f3" => { self.find_step(!shift, cx); return; }
            "tab" | "down" | "up" if folder => {
                let mut order = vec![FF::Q];
                if self.find.replace { order.push(FF::R); }
                if self.find.show_filters { order.push(FF::Inc); order.push(FF::Exc); }
                if order.len() > 1 {
                    let n = order.len();
                    let at = order.iter().position(|f| *f == self.find.focus).unwrap_or(0);
                    self.find.focus = order[if shift { (at + n - 1) % n } else { (at + 1) % n }];
                    cx.notify();
                }
                return;
            }
            "tab" | "down" | "up" => { if self.find.replace && !folder { self.find.focus = if self.find.focus == FF::Q { FF::R } else { FF::Q }; cx.notify(); } return; }
            _ => {}
        }
        let focus = self.find.focus;
        let inp = if folder { match focus { FF::Inc if self.find.show_filters => &mut self.find.inc, FF::Exc if self.find.show_filters => &mut self.find.exc, FF::R if self.find.replace => &mut self.find.r, _ => &mut self.find.q } }
            else if focus == FF::R { &mut self.find.r } else { &mut self.find.q };
        if let Some(changed) = inp.handle(k, cx) {
            if changed && !folder && focus != FF::R { self.research(true, cx); }
            if changed && folder && matches!(focus, FF::Inc | FF::Exc) { self.save_settings(); }
            if changed && folder && !(focus == FF::R && self.find.replace) { self.folder_live_changed(cx); }
            cx.notify();
        }
    }

    fn opts_changed(&mut self, cx: &mut Context<Self>) {
        if self.find_open { self.research(true, cx); }
        else if self.side_search { self.folder_live_changed(cx); }
        cx.notify();
    }

    fn key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        if self.bcard.is_some() { self.blame_dismiss(); cx.notify(); }
        let k = &ev.keystroke;
        let key = k.key.as_str();
        let m = &k.modifiers;
        let (ctrl, shift) = (cmd(m), m.shift);
        let rctrl = m.control && !m.alt;
        let word = if cfg!(target_os = "macos") { m.alt } else { ctrl };
        let chord = std::mem::take(&mut self.pui.chord);
        if let Some(d) = &self.dialog {
            // Enter never confirms a destructive dialog (Cancel is the default); confirm by click only.
            match (key, d) {
                (_, Dialog::Busy(..)) => {}
                ("escape", _) => { self.dialog = None; }
                ("enter", Dialog::Msg(..) | Dialog::Assoc(..)) => { self.dialog = None; }
                _ => {}
            }
            cx.notify();
            return;
        }
        if self.git_root.is_some() && self.git_trust.is_none() {
            if key == "escape" { self.git_trust = Some(false); cx.notify(); }
            return;
        }
        if let Some(id) = self.confirm {
            match key {
                "enter" => if let Some(i) = self.tab_ix(id) { self.save_and_close(i, cx) } else { self.confirm = None; cx.notify(); },
                "escape" => { self.confirm = None; cx.notify(); }
                _ => {}
            }
            return;
        }
        if self.conflict.is_some() {
            // Overwrite / Reload lose data: click only.
            if key == "escape" { self.conflict = None; cx.notify(); }
            return;
        }
        if self.tabs.iter().any(|t| t.diff.as_ref().is_some_and(|d| d.confirm.is_some())) {
            if key == "escape" { for t in self.tabs.iter_mut() { if let Some(d) = t.diff.as_mut() { d.confirm = None; } } cx.notify(); }
            return;
        }
        if self.quit_confirm {
            match key {
                "enter" => self.quit_save_all(cx),
                "escape" => { self.quit_confirm = false; cx.notify(); }
                _ => {}
            }
            return;
        }
        if m.alt && !m.control && !m.shift {
            if let Some(i) = ["f", "e", "v", "g", "t", "h"].iter().position(|k| *k == key) { self.menu = if self.menu == Some(i) { None } else { Some(i) }; cx.notify(); return; }
        }
        if self.menu.is_some() && key == "escape" { self.menu = None; cx.notify(); return; }
        if self.col_menu.is_some() && key == "escape" { self.col_menu = None; cx.notify(); return; }
        if self.tmenu.is_some() { if key == "escape" { self.tmenu = None; cx.notify(); } return; }
        if self.lang_menu.is_some() { self.lang_key(ev, cx); return; }
        if self.qs.is_some() { self.qs_key(ev, cx); return; }
        if self.gv.picker && self.gv.pick_focus && self.side_changes { self.gv_pick_key(ev, cx); return; }
        if self.tedit.is_some() { self.tedit_key(ev, cx); return; }
        if (key == "`" || key == "~") && rctrl && ev.keystroke.modifiers.shift { self.term_new(None, false, cx); return; }
        if key == "5" && rctrl && ev.keystroke.modifiers.shift && !self.terms.is_empty() { self.term_new(None, true, cx); return; }
        if key == "`" && rctrl { self.term_toggle(cx); return; }
        if self.term_open && self.term_focus && !self.terms.is_empty() { self.term_key(ev, cx); return; }
        if self.sv_key(ev, cx) { return; }
        if ctrl {
            match key {
                "p" if !shift && !m.alt => { self.qs_toggle(cx); return; }
                "f" if shift => { self.side_search = true; self.find.focus = FF::Q; self.find_active = true; if let Some(s) = self.selection_text() { if !s.contains('\n') && s.len() < 200 && !s.is_empty() { self.find.q.set(&s); } } cx.notify(); return; }
                "f" => { self.open_find(false, cx); return; }
                "h" => { self.open_find(true, cx); return; }
                "g" => { self.goto = Some(String::new()); cx.notify(); return; }
                "s" => { self.save(cx); return; }
                "\\" => { self.split_active(cx); return; }
                "1" | "2" | "3" => { let n = key.parse::<usize>().unwrap_or(1) - 1; self.focus_pane(n, cx); return; }
                "k" => { self.pui.chord = true; return; }
                "left" | "right" if chord => { self.focus_step(if key == "left" { -1 } else { 1 }, cx); return; }
                // macOS has no menu bar entry for Quit (Nib draws its own menus), so Cmd+Q is handled here.
                #[cfg(target_os = "macos")]
                "q" if !shift => { self.request_quit(cx); return; }
                "w" => { let i = self.active; self.request_close(i, cx); return; }
                _ => {}
            }
        }
        if let Some(buf) = self.goto.as_mut() {
            match key {
                "escape" => { self.goto = None; }
                "enter" => { let n = buf.parse::<usize>().ok(); self.goto = None; if let Some(n) = n { self.goto_line(n, cx); } }
                "backspace" => { buf.pop(); }
                _ => { if let Some(c) = &k.key_char { if c.chars().all(|c| c.is_ascii_digit()) && buf.len() < 12 { buf.push_str(c); } } }
            }
            cx.notify();
            return;
        }
        if self.sql_key(ev, cx) { return; }
        if self.tree_focus && !self.find_active && !self.side_search && !self.side_changes && !ctrl && !m.alt && !m.shift && self.tree_key(key, cx) { return; }
        if self.find_active && (self.find_open || self.side_search) { self.find_key(ev, cx); return; }
        if key == "f3" && self.find_open { self.find_step(!shift, cx); return; }
        if key == "escape" && self.find_open { self.find_open = false; cx.notify(); return; }
        if self.tab().is_none() { return; }
        if self.tabs.get(self.active).is_some_and(|t| !matches!(t.x.view, views::View::Text)) {
            // image / database tabs have no text cursor
            if matches!(self.tabs[self.active].x.view, views::View::Image(_)) {
                match key { "+" | "=" => self.img_cmd("in", cx), "-" => self.img_cmd("out", cx), "0" => self.img_cmd("fit", cx), "1" => self.img_cmd("100", cx), _ => {} }
            }
            return;
        }
        if self.tabs.get(self.active).is_some_and(|t| t.x.pmode == views::PMode::Preview && t.diff.is_none()) && !(ctrl && key == "c") { return; }
        if ctrl {
            match key {
                "a" => { self.select_all(cx); return; }
                "c" => { self.copy(false, cx); return; }
                "x" => { self.copy(true, cx); return; }
                "v" => { self.paste(cx); return; }
                "z" if !shift => { self.undo(false, cx); return; }
                "z" | "y" => { self.undo(true, cx); return; }
                _ => {}
            }
        }
        match key {
            "left" | "right" | "up" | "down" | "home" | "end" | "pageup" | "pagedown" => self.move_key(key, word, shift, cx),
            "enter" => self.newline(cx),
            "tab" => self.tab_key(cx),
            "backspace" => self.delete(true, word, cx),
            "delete" => self.delete(false, word, cx),
            "escape" => {}
            _ => {
                if (m.control && !m.alt) || m.platform { return; }
                if let Some(c) = k.key_char.as_deref() { if !c.chars().any(|c| c.is_control()) { self.insert_text(c, cx); } }
            }
        }
    }

    /// Scripted test hook; returns ms to wait before the next command.
    #[cfg(feature = "testhooks")]
    fn run_cmd(&mut self, cmd: &str, cx: &mut Context<Self>) -> Option<u64> {
        let (name, arg) = cmd.split_once(':').unwrap_or((cmd, ""));
        let arg = arg.replace("\\n", "\n").replace("\\t", "\t");
        let num = |s: &str| s.trim().parse::<usize>().unwrap_or(1).saturating_sub(1);
        match name {
            "goto" => self.goto_line(arg.parse().unwrap_or(1), cx),
            "sel" => {
                // sel:L:C-L:C (1-based)
                let p: Vec<usize> = arg.split(|c| c == ':' || c == '-').map(num).collect();
                if p.len() == 4 { if let Some(t) = self.tabs.get_mut(self.active) { t.sel = Sel { anchor: Pos { line: p[0], col: p[1] }, head: Pos { line: p[2], col: p[3] } }; } }
                cx.notify();
            }
            "type" => self.insert_text(&arg, cx),
            "bs" => self.delete(true, false, cx),
            "del" => self.delete(false, false, cx),
            "enter" => self.newline(cx),
            "tab" => self.tab_key(cx),
            "undo" => self.undo(false, cx),
            "redo" => self.undo(true, cx),
            "save" => self.save(cx),
            "copy" => self.copy(false, cx),
            "cut" => self.copy(true, cx),
            "paste" => self.paste(cx),
            "all" => self.select_all(cx),
            "move" => { let mut it = arg.split(','); let k = it.next().unwrap_or(""); let sh = it.next() == Some("shift"); self.move_key(k, false, sh, cx); }
            "find" => { self.find.q.set(&arg); self.find.q.deselect(); self.find_open = true; self.find_active = true; self.find.focus = FF::Q; self.research(true, cx); return Some(600); }
            "replace" => { self.find.r.set(&arg); self.find.r.deselect(); self.find.replace = true; cx.notify(); }
            "flag" => { match arg.as_str() { "case" => self.find.opts.case ^= true, "word" => self.find.opts.word ^= true, "regex" => self.find.opts.regex ^= true, "preserve" => self.find.opts.preserve ^= true, _ => {} } self.opts_changed(cx); return Some(600); }
            "next" => self.find_step(true, cx),
            "prev" => self.find_step(false, cx),
            "repl" => { self.replace_current(cx); return Some(700); }
            "replall" => { self.replace_all(cx); return Some(700); }
            "folder" => { self.find.q.set(&arg); self.find.q.deselect(); self.side_search = true; self.find_active = true; self.folder_search(cx); return Some(800); }
            // filters:<include>|<exclude> opens the "..." filter inputs with these values
            "filters" => { let (i, e) = arg.split_once('|').unwrap_or((&arg, "")); self.find.inc.set(i); self.find.inc.deselect(); if !e.is_empty() { self.find.exc.set(e); self.find.exc.deselect(); } self.find.show_filters = true; self.side_search = true; cx.notify(); }
            "hit" => self.open_hit(arg.parse().unwrap_or(0), cx),
            // flive:on|off|toggle (live search setting) | ftype:<text> (set the folder query as if typed: debounced when live) |
            // fgroup:<n> (fold/unfold file group n) | fgroup:all|none (fold or unfold every file) | fenter (Enter in the query box)
            "flive" => { let on = match arg.as_str() { "on" => true, "off" => false, _ => !self.find.live }; self.set_live(on, cx); }
            "ftype" => { self.find.q.set(&arg); self.find.q.deselect(); self.side_search = true; self.find_active = true; self.find.focus = FF::Q; self.folder_live_changed(cx); cx.notify(); return Some(900); }
            "fgroup" => match arg.as_str() {
                "all" => { self.find.collapsed = self.find.groups.iter().map(|g| g.rel.clone()).collect(); self.rebuild_frows(); cx.notify(); }
                "none" => { self.find.collapsed.clear(); self.rebuild_frows(); cx.notify(); }
                n => self.toggle_group(n.parse().unwrap_or(usize::MAX), cx),
            },
            "fenter" => { self.folder_search(cx); return Some(800); }
            // frep:<text> (open the folder Replace box with this text) | frepone:<hit> | frepfile:<n> (replace all in file group n) |
            // frepall (opens the confirm dialog) | fdialogok (OK in that dialog) | fdismiss:<hit> | fdismissfile:<n>; indices are 0-based like `hit`/`fgroup`
            "frep" => { self.find.r.set(&arg); self.find.r.deselect(); self.find.replace = true; self.side_search = true; cx.notify(); }
            "frepone" => { self.replace_hits(RScope::One(arg.parse().unwrap_or(usize::MAX)), cx); return Some(900); }
            "frepfile" => { self.replace_hits(RScope::File(arg.parse().unwrap_or(usize::MAX)), cx); return Some(900); }
            "frepall" => self.ask_replace_all(cx),
            "fdialogok" => { if matches!(self.dialog, Some(Dialog::ReplaceAll(..))) { self.dialog = None; self.confirm_replace_all(cx); return Some(900); } }
            "fdismiss" => self.dismiss_hits(RScope::One(arg.parse().unwrap_or(usize::MAX)), cx),
            "fdismissfile" => self.dismiss_hits(RScope::File(arg.parse().unwrap_or(usize::MAX)), cx),
            "hs" => { self.hscroll_by(arg.parse().unwrap_or(0.0)); cx.notify(); }
            "sidebar" => { self.sidebar_w = arg.parse().unwrap_or(SIDEBAR_DEFAULT); cx.notify(); }
            "open" => { let p = PathBuf::from(&arg); let p = if p.is_absolute() { p } else { self.root.clone().unwrap_or_default().join(p) }; self.open_file(p, cx); }
            "close" => { let i = self.active; self.request_close(i, cx); }
            // panes: split | side:<path> | focus:N | join | tmove | tmenu_at:N (open the tab menu of tab N) | tabmenu:split|move|close | mclick:X:Y (synthetic click on a pane)
            "split" => { self.split_active(cx); return Some(400); }
            "side" => { let p = PathBuf::from(&arg); let p = if p.is_absolute() { p } else { self.root.clone().unwrap_or_default().join(p) }; self.open_side(p, cx); return Some(400); }
            "focus" => { let n = num(&arg); self.focus_pane(n, cx); }
            "join" => self.join_focused(cx),
            "tmove" => { let i = self.active; self.move_tab_side(i, cx); }
            "tabmenu" => { if let Some(id) = self.tabs.get(self.active).map(|t| t.id) { let a = match arg.as_str() { "split" => panes::TMAct::Split, "move" => panes::TMAct::MoveSide, _ => panes::TMAct::Close }; self.tab_menu_act(id, a, cx); return Some(400); } }
            "panes" => { self.dialog = Some(Dialog::Msg("panes".into(), format!("focus={} active={} groups={:?}", self.panes.focus, self.active, self.panes.groups.iter().map(|g| (g.ids.clone(), g.active)).collect::<Vec<_>>()))); cx.notify(); }
            // closeat:N closes tab N (1-based) the way a title-bar click would, whatever modal is open (test of modal-by-id)
            "closeat" => { let i = num(&arg); self.request_close(i, cx); }
            "changes" | "git" => { self.side_changes = true; self.refresh_git(cx); return Some(900); }
            "gpick" | "gpickf" | "gbranch" | "ghist" | "gmore" | "gcommit" | "gfile" | "gcompare" | "gcmpcoll" | "gcmp" | "gcmpgrp" | "gcmpclose" | "gcmenu" => return self.gv_hook(name, &arg, cx),
            "diff" => { let n: usize = arg.parse().unwrap_or(0); self.open_diff(n, cx); return Some(500); }
            "dmode" => { let i = self.active; self.set_diff_mode(i, arg != "unified", cx); }
            "refresh" => self.refresh_git(cx),
            "binline" => { self.blame_inline ^= true; self.blame_touch(0, false, cx); }
            "bgutter" => { self.blame_gutter ^= true; self.blame_touch(0, false, cx); }
            "bhover" => {
                let n = num(&arg);
                let y = if let Some(t) = self.tab() { (n as f32 - top_line(&t.scroll) as f32) * LINE_H + PAD + LINE_H * 0.5 } else { 0.0 };
                self.blame_open_card(n, 60.0, y, cx);
            }
            "bshow" => { let n = num(&arg); let c = self.tab().and_then(|t| t.blame.data.as_ref().and_then(|d| d.at(n)).cloned()); if let Some(c) = c { self.show_commit(&c.hash, &c.file, cx); return Some(700); } }
            "bclose" => { self.blame_dismiss(); cx.notify(); }
            "wait" => return arg.parse().ok(),
            // tree hooks: expand:<row name> toggles that folder row, files = back to the tree, gcoll:<kind order> toggles a Changes group
            "expand" => { if let Some(ix) = self.rows.iter().position(|r| r.is_dir && !r.expanded && r.name == arg) { self.toggle_dir(ix, cx); } }
            "select" => { if let Some(r) = self.rows.iter().find(|r| r.name == arg) { self.selected = Some(r.path.clone()); } cx.notify(); }
            "files" => { self.side_changes = false; self.side_search = false; cx.notify(); }
            // tree menu hooks: tmenu:<row name|empty> tact:<open|side|reveal|term|selcmp|cmpwith|copy|copyrel|rename|delete|newfile|newfolder|findin|refresh>
            // tin:<text> tcommit tcancel tkey:<f2|delete> dlgok langmenu langfilter:<text> lang:<label|auto> dump:<file> clip:<file>
            "tmenu" => {
                let t = if arg.is_empty() { None } else { self.rows.iter().find(|r| r.name == arg).map(|r| (r.path.clone(), r.is_dir)) };
                self.open_tree_menu(point(px(60.), px(140.)), t, cx);
            }
            "tact" => {
                use treeops::TAct::*;
                let t = self.tmenu.take().and_then(|m| m.target);
                let a = match arg.as_str() { "open" => Open, "side" => OpenSide, "reveal" => Reveal, "term" => Terminal, "selcmp" => SelCompare, "cmpwith" => CompareWith, "copy" => CopyPath, "copyrel" => CopyRel,
                    "rename" => Rename, "delete" => Delete, "newfile" => NewFile, "newfolder" => NewFolder, "findin" => FindIn, _ => Refresh };
                self.tree_act(a, t, cx);
                return Some(400);
            }
            // Changes list menu: chmenu:<repo-relative path> chact:<changes|open|reveal|stage>; dfull:<0|1> diff tabs whole file or changes
            "chmenu" => { if let Some(c) = self.changes.iter().find(|c| c.path == arg).cloned() { self.open_change_menu(point(px(60.), px(140.)), c.path, c.kind, c.code, cx); } }
            "chact" => {
                use treeops::TAct::*;
                if let Some(g) = self.tmenu.take().and_then(|m| m.git) {
                    let a = match arg.as_str() { "changes" => OpenChanges, "open" => Open, "stage" => StageFile, _ => RevealInTree };
                    self.change_act(a, g, cx);
                }
                return Some(600);
            }
            "dfull" => { self.set_diff_full(arg == "1", cx); return Some(400); }
            "tin" => { if let Some(e) = self.tedit.as_mut() { e.inp.set(&arg); e.inp.deselect(); e.err = if arg.is_empty() { None } else { fsys::name_error(&arg) }; } cx.notify(); }
            "tcommit" => { self.tedit_commit(cx); return Some(500); }
            "tcancel" => { self.tedit_cancel(); cx.notify(); }
            "tkey" => { self.tree_focus = true; self.find_active = false; self.tree_key(&arg, cx); }
            "assocdlg" => { let r = assoc::report(); self.dialog = Some(Dialog::Assoc(r.text(), true, r.blocked())); cx.notify(); }
            "dlgok" => { match self.dialog.clone() { Some(Dialog::Trash(p, ..)) => { self.dialog = None; self.trash_run(p, cx); return Some(1200); } Some(Dialog::Msg(..)) => self.dialog = None, Some(Dialog::GetGit) => { self.get_git(false, cx); return Some(500); } _ => {} } cx.notify(); }
            "langmenu" => self.lang_toggle(cx),
            // quick switcher: qs (toggle), qsf:<filter>, qsdown, qsenter
            "qs" => self.qs_toggle(cx),
            "qsf" => { if let Some(q) = self.qs.as_mut() { q.inp.set(&arg); q.inp.deselect(); q.sel = 0; } cx.notify(); return Some(1200); }
            "qsdown" => { if let Some(q) = self.qs.as_mut() { q.sel += 1; } cx.notify(); }
            "qsenter" => { let it = self.qs.as_ref().and_then(|q| self.qs_items().get(q.sel).cloned()); if let Some(quick::QItem::Tab(i)) = it { self.qs = None; self.activate(i, cx); } else if let Some(quick::QItem::File(p)) = it { self.qs = None; self.open_file(p, cx); } cx.notify(); }
            "langfilter" => { if let Some(i) = self.lang_menu.as_mut() { i.set(&arg); i.deselect(); } cx.notify(); }
            "lang" => { let l = hl::languages().into_iter().find(|(n, _)| *n == arg).map(|x| x.1); self.set_lang(l, cx); }
            "clip" => { let t = cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default(); let _ = std::fs::write(&arg, t); }
            "fkey" => { let mut it = arg.split(','); let k = it.next().unwrap_or("").to_string(); let (c, sh) = (it.clone().any(|m| m == "ctrl"), it.any(|m| m == "shift")); let ch = if k.chars().count() == 1 { Some(k.clone()) } else { None }; let inp = if self.find.focus == FF::R { &mut self.find.r } else { &mut self.find.q }; inp.key(&k, ch.as_deref(), c, sh, None); cx.notify(); }
            "fclick" => { let v: Vec<&str> = arg.split(',').collect(); let x: f32 = v.first().and_then(|s| s.parse().ok()).unwrap_or(0.); self.find.q.click_at(x, v.contains(&"shift"), v.get(1).and_then(|s| s.parse().ok()).unwrap_or(1)); cx.notify(); }
            "dump" => {
                let mut o = String::new();
                { let q = &self.find.q; let (l, xs) = q.measured(); o += &format!("findq {:?} anchor {} cur {} sel {:?} left {l:.1} xs {:?}
", q.text, q.anchor(), q.cur(), q.selected(), xs.iter().map(|x| (x * 10.).round() / 10.).collect::<Vec<_>>()); }
                o += &self.gv_dump();
                o += &format!("fsearch live {} busy {} done {} hits {} groups {} rows {} collapsed {} replace {} rbusy {} rnotice {:?}\n", self.find.live, self.find.folder_busy, self.find.folder_done, self.find.hits.len(), self.find.groups.len(), self.find.frows.len(), self.find.collapsed.len(), self.find.replace, self.find.rep_busy, self.find.rep_notice);
                for t in &self.tabs { o += &format!("tab {} | {} | {} | {:?} | dirty {}
", t.path.display(), t.name, t.hl.borrow().label(), t.x.pmode, matches!(&t.buf, Buf::Edit(e) if e.dirty())); }
                o += &format!("qs {:?}
", self.qs.as_ref().map(|q| (q.inp.text.clone(), q.sel, q.files.as_ref().map(|f| f.len()), self.qs_items().len())));
                o += &format!("selected {:?}
compare {:?}
", self.selected, self.compare_sel);
                o += &format!("dialog {}
", match &self.dialog { Some(Dialog::Msg(t, b)) => format!("msg {t}: {b}"), Some(Dialog::Trash(p, d, n)) => format!("trash {} {d} {n}", p.display()), Some(Dialog::Busy(..)) => "busy".into(), Some(Dialog::Link(u)) => format!("link {u}"), Some(Dialog::GetGit) => "getgit".into(), Some(Dialog::Assoc(b, r, k)) => format!("assoc {r} {k}: {b}"), Some(Dialog::ReplaceAll(n, f, t)) => format!("replaceall {n} {f} {t}"), Some(_) => "other".into(), None => "none".into() });
                o += &format!("tedit {:?}
find_inc {}
term {}
", self.tedit.as_ref().map(|e| (e.inp.text.clone(), e.err.clone())), self.find.inc.text, self.term_open);
                o += &format!("rows {}
", self.rows.iter().map(|r| format!("{}{}", r.name, if r.ph { "<ph>" } else { "" })).collect::<Vec<_>>().join(","));
                let _ = std::fs::write(&arg, o);
            }
            "sv" => return self.sv_hook(&arg, cx),
            "pmode" => { self.set_pmode(match arg.as_str() { "preview" => views::PMode::Preview, "split" => views::PMode::Split, _ => views::PMode::Source }, cx); return Some(700); }
            "imgz" => self.img_cmd(&arg, cx),
            "link" => { self.pv_link(arg.clone(), cx); }
            "cmp" => { if let Some((a, b)) = arg.split_once('|') { self.compare_files(PathBuf::from(a), PathBuf::from(b), cx); return Some(1500); } }
            "sqlsel" => { if let Some(id) = self.tabs.get(self.active).map(|t| t.id) { self.sql_select(id, num(&arg), cx); return Some(500); } }
            "sqlq" => { if let Some((_, s)) = self.sql_active_pub() { s.q.text = arg.clone(); s.q.cur = arg.chars().count(); s.q_open = true; } cx.notify(); }
            "sqlrun" => { if let Some(id) = self.tabs.get(self.active).map(|t| t.id) { self.sql_run(id, cx); return Some(800); } }
            "sqlcancel" => { if let Some(id) = self.tabs.get(self.active).map(|t| t.id) { self.sql_cancel(id, cx); return Some(500); } }
            "sqlsort" => { if let Some(id) = self.tabs.get(self.active).map(|t| t.id) { self.sql_sort(id, num(&arg), cx); return Some(500); } }
            "sqlpage" => { if let Some(id) = self.tabs.get(self.active).map(|t| t.id) { self.sql_page_step(id, arg != "prev", cx); return Some(500); } }
            "sqlschema" => { if let Some(id) = self.tabs.get(self.active).map(|t| t.id) { self.sql_toggle_schema(id, cx); return Some(500); } }
            "sqlcell" => { let p: Vec<usize> = arg.split(':').map(num).collect(); if p.len() == 2 { if let Some(id) = self.tabs.get(self.active).map(|t| t.id) { self.sql_pick_cell(id, sqlview::Gid::Main, p[0], p[1], cx); } } }
            "sqlcopy" => { if let Some(id) = self.tabs.get(self.active).map(|t| t.id) { self.sql_copy(id, arg == "row", cx); } }
            "wvscripts" => { if let Some(id) = self.tabs.get(self.active).map(|t| t.id) { self.wv_scripts_click(id, cx); } }
            "wvok" => { if let Some(Dialog::Scripts(id)) = self.dialog.clone() { self.dialog = None; self.wv_set_scripts(id, true, cx); } return Some(800); }
            "wvsimpl" => { if let Some(id) = self.tabs.get(self.active).map(|t| t.id) { self.wv_simplified_click(id, cx); } }
            "wvdump" => { let _ = std::fs::write(&arg, format!("html {}
dir {:?}
unavailable {:?}
", self.wv.count_html(), self.wv.dir(), self.wv.unavailable())); }
            "quit" => { cx.quit(); }
            "gcoll" => { self.ch_coll ^= 1 << arg.parse::<u8>().unwrap_or(0); self.rebuild_crows(); cx.notify(); }
            _ => { if let Some(r) = self.term_cmd(name, &arg, cx) { return r; } return self.test_cmd(name, &arg, cx) }
        }
        None
    }

    fn hscroll_by(&mut self, dx: f32) {
        let b = self.tb();
        let (cw, bw) = (self.cw, self.blame_w());
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let view = (f32::from(b.size.width) - bw - gutter_w(t.buf.line_count(), cw) - 16.0).max(40.0);
        let max = (t.max_w.get() + 40.0 - view).max(0.0);
        t.hscroll = (t.hscroll + dx).clamp(0.0, max);
    }

    /// Persist theme/size/sidebar, only when something differs from what was loaded (so nothing is written otherwise).
    fn save_settings(&self) {
        if self.purged { return; }
        let r = |x: f32| x.round();
        let cur = sys::Settings {
            dark: if self.theme_touched { self.pref } else { self.saved.dark },
            w: if self.vp_w > 0.0 { r(self.vp_w) } else { self.saved.w },
            h: if self.vp_h > 0.0 { r(self.vp_h) } else { self.saved.h },
            sidebar: r(self.sidebar_w),
            cols: self.cols,
            blame_inline: self.blame_inline,
            blame_gutter: self.blame_gutter,
            search_include: self.find.inc.text.clone(),
            search_exclude: self.find.exc.text.clone(),
            search_use_ignore: self.find.use_ignore,
            search_live: self.find.live,
            diff_full: self.diff_full,
        };
        let old = sys::Settings { w: r(self.saved.w), h: r(self.saved.h), sidebar: r(self.saved.sidebar), ..self.saved.clone() };
        if cur != old { let _ = cur.save(); }
    }

    /// Runs a slow system job (PowerShell / reg.exe) off the UI thread behind a button-less busy dialog.
    fn menu_job(&mut self, busy: &str, work: impl FnOnce() -> String + Send + 'static, cx: &mut Context<Self>) {
        self.menu_job_titled("Right-click menu".into(), busy, work, cx)
    }

    fn menu_job_titled(&mut self, title: String, busy: &str, work: impl FnOnce() -> String + Send + 'static, cx: &mut Context<Self>) {
        if matches!(self.dialog, Some(Dialog::Busy(..))) { return; }
        self.dialog = Some(Dialog::Busy(title.clone(), format!("{busy}
This can take a few seconds.")));
        cx.spawn(async move |this, cx| {
            let m = cx.background_spawn(async move {
                #[cfg(feature = "testhooks")]
                if let Some(ms) = std::env::var("NIB_JOB_DELAY").ok().and_then(|v| v.parse::<u64>().ok()) { std::thread::sleep(std::time::Duration::from_millis(ms)); }
                work()
            }).await;
            this.update(cx, |n, cx| { n.dialog = Some(Dialog::Msg(title, m)); cx.notify(); }).ok();
        }).detach();
    }

    /// Register Nib for the code file types (or remove that) off the UI thread, then show what double-click does now.
    fn assoc_job(&mut self, remove: bool, cx: &mut Context<Self>) {
        if matches!(self.dialog, Some(Dialog::Busy(..))) { return; }
        let title = "Default editor".to_string();
        self.dialog = Some(Dialog::Busy(title.clone(), if remove { "Removing the file type registrations...".into() } else { "Registering file types...".into() }));
        cx.spawn(async move |this, cx| {
            let d = cx.background_spawn(async move {
                if remove { return Dialog::Msg(title, match assoc::uninstall(false) { Ok(m) | Err(m) => m }); }
                match assoc::install() { Ok(r) => Dialog::Assoc(r.text(), true, r.blocked()), Err(e) => Dialog::Msg(title, e) }
            }).await;
            this.update(cx, |n, cx| { n.dialog = Some(d); cx.notify(); }).ok();
        }).detach();
    }

    /// Get git (portable MinGit, or winget) off the UI thread, then reload the changes.
    fn get_git(&mut self, winget: bool, cx: &mut Context<Self>) {
        self.dialog = Some(Dialog::Busy("Git".into(), format!("{}\nThis can take a minute.", if winget { "Installing Git for Windows with winget..." } else { "Downloading portable Git..." })));
        let data = sys::data_dir();
        cx.spawn(async move |this, cx| {
            let m = cx.background_spawn(async move {
                let log = std::sync::Mutex::new(Vec::<String>::new());
                let r = nib_web::gitbin::install(&data, winget, &|m| log.lock().unwrap_or_else(|e| e.into_inner()).push(m.to_string()));
                let mut lines = log.into_inner().unwrap_or_else(|e| e.into_inner());
                match r { Ok(p) => lines.push(format!("Git is ready: {}", p.display())), Err(e) => lines.push(format!("Git was not installed: {e}")) }
                lines.join("\n")
            }).await;
            this.update(cx, |n, cx| { n.dialog = Some(Dialog::Msg("Git".into(), m)); n.git_err = None; n.refresh_git(cx); cx.notify(); }).ok();
        }).detach();
    }

    fn system_dark(w: &Window) -> bool { !matches!(w.appearance(), WindowAppearance::Light | WindowAppearance::VibrantLight) }

    /// Set the theme choice (None = follow the system) and apply it.
    fn set_pref(&mut self, pref: Option<bool>, window: &mut Window, cx: &mut Context<Self>) {
        self.pref = pref;
        self.theme_touched = true;
        self.mode = if pref.unwrap_or_else(|| Self::system_dark(window)) { ThemeMode::Dark } else { ThemeMode::Light };
        theme::apply(self.mode, Some(window), cx);
        self.refresh_diff_syntax(cx);
        cx.notify();
    }

    /// System -> Light -> Dark -> System.
    fn cycle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = match self.pref { None => Some(false), Some(false) => Some(true), Some(true) => None };
        self.set_pref(next, window, cx);
    }

    fn open_folder(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        let dir = clean(dir.canonicalize().unwrap_or(dir));
        self.tedit_cancel();
        self.tmenu = None;
        self.compare_sel = None;
        self.rows = fsys::read_dir(&dir, 0);
        self.root = Some(dir.clone());
        self.target = Target::Folder(dir);
        self.selected = None;
        self.side_search = false;
        self.side_changes = false;
        self.changes.clear();
        self.deco.clear();
        self.dots.clear();
        self.crows.clear();
        self.git_trust = None;
        self.init_git();
        self.refresh_git(cx);
        cx.notify();
    }

    fn pick(&mut self, folder: bool, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: !folder, directories: folder, multiple: !folder, prompt: None });
        cx.spawn(async move |this, cx| {
            let r = rx.await; if let Ok(Err(e)) = &r { let m = e.to_string(); this.update(cx, |t, cx| { t.dialog = Some(Dialog::Msg("Open".into(), format!("The file chooser is not available: {m}"))); cx.notify(); }).ok(); }
            if let Ok(Ok(Some(ps))) = r {
                this.update(cx, |t, cx| { for p in ps { if folder { t.open_folder(p, cx) } else { t.open_file(p, cx) } } }).ok();
            }
        }).detach();
    }

    fn save_all(&mut self, cx: &mut Context<Self>) {
        for i in 0..self.tabs.len() {
            if !matches!(&self.tabs[i].buf, Buf::Edit(e) if e.dirty()) { continue; }
            match self.try_save(i, false) {
                Ok(true) => {}
                Ok(false) => { self.show_tab(i); self.conflict = self.tab_id(i).map(|id| (id, false)); break; }
                Err(()) => { self.show_tab(i); break; }
            }
        }
        cx.notify();
    }

    // ---- Share over web ----
    fn share_open(&mut self) {
        self.dialog = Some(Dialog::Share(match cli::share_running() {
            Some(r) => cli::Share::Running(r),
            None => {
                let root = self.root.clone().or_else(|| self.tabs.get(self.active).filter(|t| t.diff.is_none()).and_then(|t| t.path.parent().map(|p| p.to_path_buf())));
                match root { Some(r) => cli::Share::Choose(r), None => cli::Share::Failed("Open a folder or a file first.".into()) }
            }
        }));
    }

    fn share_begin(&mut self, root: PathBuf, mode: cli::ShareMode, cx: &mut Context<Self>) {
        self.dialog = Some(Dialog::Share(cli::Share::Starting(root.clone(), mode)));
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { cli::share_start(&root, mode) }).await;
            this.update(cx, |n, cx| {
                if matches!(n.dialog, Some(Dialog::Share(cli::Share::Starting(..)))) {
                    n.dialog = Some(Dialog::Share(match r { Ok(run) => cli::Share::Running(run), Err(e) => cli::Share::Failed(e) }));
                }
                cx.notify();
            }).ok();
        }).detach();
        cx.notify();
    }

    fn share_end(&mut self, cx: &mut Context<Self>) {
        self.dialog = Some(Dialog::Busy("Share over web".into(), "Stopping the web server...".into()));
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async { cli::share_stop() }).await;
            this.update(cx, |n, cx| { n.dialog = match r { Ok(()) => None, Err(e) => Some(Dialog::Msg("Share over web".into(), format!("Could not stop the server: {e}"))) }; cx.notify(); }).ok();
        }).detach();
        cx.notify();
    }

    fn share_view(&self, sh: &cli::Share, p: Palette, win_h: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let note = "Read-only: nothing can be edited or run through the web view. Access needs the secret link.";
        let mut lines: Vec<String> = vec![];
        let mut row = h_flex().gap_2().justify_end().flex_wrap();
        let title;
        match sh {
            cli::Share::Choose(root) => {
                title = "Share over web".to_string();
                lines.push(format!("Folder: {}", root.display()));
                lines.push(note.into());
                lines.push("LAN and Tailscale make the link reachable from other devices. LAN uses plain HTTP: the link can be sniffed on untrusted networks.".into());
                let cancel = small_btn("sh-cancel", "Cancel", false, p).tooltip(crate::tip("Close this dialog without sharing anything")).px_3().on_click(cx.listener(|t, _, _, cx| { t.dialog = None; cx.notify(); }));
                let mk = |id: &'static str, label: &str, mode: cli::ShareMode, on: bool, root: PathBuf, cx: &mut Context<Self>| small_btn(id, label, on, p).tooltip(crate::tip(match mode { cli::ShareMode::Lan => "Share on your local network over plain HTTP; anyone on the network who gets the link can read the folder", cli::ShareMode::Tailscale => "Share to your Tailscale devices only; the link works on your phone through the VPN", _ => "Share only on this computer; the link works here and nothing else can reach it" })).px_3().on_click(cx.listener(move |t, _, _, cx| t.share_begin(root.clone(), mode, cx)));
                row = row.child(cancel)
                    .child(mk("sh-lan", "LAN (plain HTTP)", cli::ShareMode::Lan, false, root.clone(), cx))
                    .child(mk("sh-ts", "Tailscale", cli::ShareMode::Tailscale, false, root.clone(), cx))
                    .child(mk("sh-lo", "Loopback only", cli::ShareMode::Loopback, true, root.clone(), cx));
            }
            cli::Share::Starting(root, mode) => {
                title = "Share over web".to_string();
                lines.push(format!("Starting the {} server for {} ...", mode.label(), root.display()));
                row = row.child(small_btn("sh-close", "Close", false, p).tooltip(crate::tip("Close this dialog; sharing keeps running if it is already on")).px_3().on_click(cx.listener(|t, _, _, cx| { t.dialog = None; cx.notify(); })));
            }
            cli::Share::Running(r) => {
                title = format!("Sharing over web ({})", r.mode.label());
                lines.push(format!("Folder: {}", r.root.display()));
                lines.push(r.url.clone());
                lines.push(note.into());
                if r.mode == cli::ShareMode::Lan { lines.push("Warning: plain HTTP on your network; anyone who sees the link can read the folder.".into()); }
                lines.push(if r.keep { "Keep running after Nib closes: yes".into() } else { "Stops when Nib closes.".into() });
                let (u1, u2, keep) = (r.url.clone(), r.url.clone(), r.keep);
                row = row.child(small_btn("sh-keep", if keep { "Stop on exit" } else { "Keep running on exit" }, false, p).tooltip(crate::tip(if keep { "Sharing stops when Nib closes" } else { "Keep the web share running after Nib closes" })).px_3().on_click(cx.listener(move |t, _, _, cx| { cli::share_set_keep(!keep); if let Some(r) = cli::share_running() { t.dialog = Some(Dialog::Share(cli::Share::Running(r))); } cx.notify(); })))
                    .child(small_btn("sh-copy", "Copy link", false, p).tooltip(crate::tip("Copy the secret link to the clipboard")).px_3().on_click(cx.listener(move |_, _, _, cx| { cx.write_to_clipboard(ClipboardItem::new_string(u1.clone())); })))
                    .child(small_btn("sh-open", "Open in browser", false, p).tooltip(crate::tip("Open the link in your default browser")).px_3().on_click(cx.listener(move |t, _, _, cx| { if !preview::open_url(&u2) { t.dialog = Some(Dialog::Msg("Open link".into(), "Could not open the link.".into())); cx.notify(); } })))
                    .child(small_btn("sh-stop", "Stop sharing", true, p).tooltip(crate::tip("Stop the web server; the link stops working")).px_3().on_click(cx.listener(|t, _, _, cx| t.share_end(cx))))
                    .child(small_btn("sh-close", "Close", false, p).tooltip(crate::tip("Close this dialog; sharing keeps running if it is already on")).px_3().on_click(cx.listener(|t, _, _, cx| { t.dialog = None; cx.notify(); })));
            }
            cli::Share::Failed(e) => {
                title = "Share over web".to_string();
                lines.push(e.clone());
                row = row.child(small_btn("sh-ok", "OK", true, p).tooltip(crate::tip("Close this message")).px_3().on_click(cx.listener(|t, _, _, cx| { t.dialog = None; cx.notify(); })));
            }
        }
        modal("dialog", 520., p, |c| c
            .child(div().text_sm().text_color(p.fg).child(title))
            .child(div().id("dialog-body").max_h(px((win_h - 34.0 - 48.0 - 130.0).max(60.0))).overflow_y_scroll().flex_none().flex().flex_col().gap_1().text_xs().text_color(p.fg_dim)
                .children(lines.into_iter().map(|l| div().child(l)).collect::<Vec<_>>()))
            .child(row))
    }

    fn menu_items(&self, i: usize) -> Vec<(&'static str, &'static str, Act, bool)> {
        let t = self.pref;
        match i {
            0 => vec![("Open File…", "", Act::OpenFile, false), ("Open Folder…", "", Act::OpenFolder, false), ("", "", Act::Sep, false),
                ("Save", "Ctrl+S", Act::Save, false), ("Save All", "", Act::SaveAll, false), ("Close Tab", "Ctrl+W", Act::CloseTab, false), ("", "", Act::Sep, false),
                ("Compare Files…", "", Act::CompareFiles, false), ("Compare Active File With…", "", Act::CompareActive, false), ("", "", Act::Sep, false),
                ("Share over web…", "", Act::Share, cli::share_running().is_some()), ("", "", Act::Sep, false),
                ("Exit", "", Act::Quit, false)],
            1 => vec![("Find", "Ctrl+F", Act::Find, false), ("Replace", "Ctrl+H", Act::Replace, false), ("Find in Files", "Ctrl+Shift+F", Act::FindInFiles, false), ("Go to Tab / File…", "Ctrl+P", Act::QuickOpen, false), ("Go to Line…", "Ctrl+G", Act::Goto, false)],
            2 => vec![("Theme: System", "", Act::Theme(None), t.is_none()), ("Theme: Light", "", Act::Theme(Some(false)), t == Some(false)), ("Theme: Dark", "", Act::Theme(Some(true)), t == Some(true)), ("", "", Act::Sep, false),
                ("Column: Size", "", Act::Col(1), self.cols & 1 != 0), ("Column: Modified", "", Act::Col(2), self.cols & 2 != 0), ("Column: Created", "", Act::Col(4), self.cols & 4 != 0), ("Column: Type", "", Act::Col(8), self.cols & 8 != 0), ("", "", Act::Sep, false),
                ("Split Editor Right", "Ctrl+\\", Act::SplitRight, false), ("Close Pane / Join", "", Act::JoinPane, self.panes.len() < 2), ("Focus Next Pane", "Ctrl+K Ctrl+→", Act::FocusNext, self.panes.len() < 2)],
            3 => vec![("Show Changes", "", Act::GitChanges, false), ("Refresh", "", Act::GitRefresh, false), ("", "", Act::Sep, false),
                ("Toggle line blame (inline)", "", Act::BlameInline, self.blame_inline), ("Toggle blame gutter", "", Act::BlameGutter, self.blame_gutter)],
            4 => vec![(if self.term_open { "Hide Terminal" } else { "Show Terminal" }, "Ctrl+`", Act::TermToggle, false), ("New Terminal", "Ctrl+Shift+`", Act::TermNew, false), ("Split Terminal", "Ctrl+Shift+5", Act::TermSplit, !self.term_open || self.terms.is_empty())],
            _ => {
                let win = cfg!(windows);
                let mut v: Vec<(&'static str, &'static str, Act, bool)> = Vec::new();
                if win { v.push(("Install right-click menu", "", Act::Install, false)); v.push(("Remove right-click menu", "", Act::Remove, false)); }
                if win { v.push((if cli::path_on_cached() { "Remove from PATH" } else { "Add to PATH" }, "", Act::PathToggle, cli::path_on_cached())); }
                if !cfg!(target_os = "macos") { v.push(("Default Editor for Code Files…", "", Act::Assoc, assoc::registered())); }
                v.push(("Delete all data…", "", Act::Purge, false)); v.push(("", "", Act::Sep, false)); v.push(("About", "", Act::About, false));
                if nib_web::gitbin::find().is_none() { v.push(("Get Git…", "", Act::GetGit, false)); }
                v
            }
        }
    }

    fn do_act(&mut self, a: Act, w: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        match a {
            Act::Sep | Act::Off => {}
            Act::Col(b) => self.cols ^= b,
            Act::SplitRight => self.split_active(cx),
            Act::JoinPane => self.join_focused(cx),
            Act::FocusNext => self.focus_step(1, cx),
            Act::BlameInline => { self.blame_inline ^= true; self.blame_dismiss(); self.blame_touch(0, false, cx); }
            Act::BlameGutter => { self.blame_gutter ^= true; self.blame_dismiss(); self.blame_touch(0, false, cx); }
            Act::OpenFile => self.pick(false, cx),
            Act::OpenFolder => self.pick(true, cx),
            Act::CloseTab => { let i = self.active; if !self.tabs.is_empty() { self.request_close(i, cx); } }
            Act::CompareFiles => self.compare_pick_two(cx),
            Act::CompareActive => self.compare_pick_with_active(cx),
            Act::Save => self.save(cx),
            Act::SaveAll => self.save_all(cx),
            Act::Quit => { if self.should_close(cx) { cx.quit(); } }
            Act::Find => self.open_find(false, cx),
            Act::Replace => self.open_find(true, cx),
            Act::FindInFiles => { self.side_search = true; self.side_changes = false; self.find.focus = FF::Q; self.find_active = true; }
            Act::Goto => self.goto = Some(String::new()),
            Act::QuickOpen => self.qs_toggle(cx),
            Act::TermToggle => self.term_toggle(cx),
            Act::TermNew => self.term_new(None, false, cx),
            Act::TermSplit => self.term_new(None, true, cx),
            Act::Theme(p) => self.set_pref(p, w, cx),
            Act::GitChanges => { if self.git_root.is_some() { self.side_changes = true; self.find_active = false; self.refresh_git(cx); } }
            Act::GitRefresh => self.refresh_git(cx),
            Act::Install => self.menu_job("Installing the right-click menu...", || match sys::install_menu() { Ok(r) => format!("{r}

{}", sys::menu_status_text()), Err(e) => e }, cx),
            Act::Remove => self.menu_job("Removing the right-click menu...", || match sys::uninstall_menu() { Ok(r) => format!("{r}

{}", sys::menu_status_text()), Err(e) => e }, cx),
            Act::Purge => self.dialog = Some(Dialog::Purge),
            Act::Assoc => self.assoc_job(false, cx),
            Act::GetGit => self.dialog = Some(Dialog::GetGit),
            Act::Share => self.share_open(),
            Act::PathToggle => self.menu_job_titled("PATH".into(), "Updating the user PATH...", || { let r = if cli::path_on_cached() { sys::path_remove_exe() } else { sys::path_add_exe() }; cli::path_refresh(); match r { Ok(m) | Err(m) => m } }, cx),
            Act::About => self.menu_job_titled(format!("About {}", branding::APP_NAME), "Reading status...", || format!("{} {} - tiny code editor
{}

{}", branding::APP_NAME, env!("CARGO_PKG_VERSION"), sys::menu_status_text(), fileicons::NOTICE.replace("## ", "").replace("# ", "")), cx),
        }
        cx.notify();
    }

    fn do_purge(&mut self) {
        self.purged = true;
        let m = format!("{}\nOnly the program itself is left: close {} and delete {} to finish.", sys::purge().join("\n"), branding::APP_NAME, sys::exe().display());
        self.dialog = Some(Dialog::Msg("Data deleted".into(), m));
    }

    fn menu_popup(&self, open: usize, p: Palette, cx: &mut Context<Self>) -> Div {
        let b = self.menu_b[0].get();
        let dark = self.mode.is_dark();
        let bg: Hsla = if dark { hsla(0., 0., 0.17, 1.) } else { hsla(0., 0., 0.98, 1.) };
        let top = b.origin.y + b.size.height + px(4.);
        let left = b.origin.x;
        const W: f32 = 150.0;
        let hover = if dark { hsla(0., 0., 1., 0.09) } else { hsla(0., 0., 0., 0.07) };
        let main = div().absolute().top(top).left(left).occlude().w(px(W)).p_1().rounded(px(RADIUS)).bg(bg)
            .border_1().border_color(p.border).text_sm().text_color(p.fg).flex().flex_col()
            .children(MENUS.iter().enumerate().map(|(i, m)| {
                let on = open == i;
                h_flex().id(("hm", i)).h(px(28.)).px_2().items_center().justify_between().rounded(px(theme::CTRL)).cursor_pointer()
                    .bg(if on { hover } else { hsla(0., 0., 0., 0.) }).hover(move |d| d.bg(hover))
                    .child(*m).child(div().text_xs().text_color(p.fg_dim).child("›"))
                    .tooltip(crate::tip(match i { 0 => "File: open, save, compare, share over web, exit", 1 => "Edit: find, replace, go to line or file", 2 => "View: theme, tree columns, split panes", 3 => "Git: changes, refresh, blame", 4 => "Terminal: show or hide the built-in terminal", _ => "Help: right-click menu, PATH, default editor, about" }))
                    .on_click(cx.listener(move |t, _, _, cx| { t.menu = Some(i); cx.notify(); }))
                    .on_hover(cx.listener(move |t, h: &bool, _, cx| { if *h && t.menu != Some(i) { t.menu = Some(i); cx.notify(); } }))
            }));
        if open == HAM || open >= MENUS.len() { return main; }
        let items = self.menu_items(open);
        let sub = div().absolute().top(top + px(open as f32 * 28.0)).left(left + px(W + 6.0)).occlude().min_w(px(230.)).p_1().rounded(px(RADIUS)).bg(bg)
            .border_1().border_color(p.border).text_sm().text_color(p.fg).flex().flex_col()
            .children(items.into_iter().enumerate().map(|(k, (label, hint, act, checked))| {
                if act == Act::Sep { return div().h(px(1.)).mx_2().my_1().bg(p.border).into_any_element(); }
                let off = act == Act::Off;
                h_flex().id(("mi", open * 16 + k)).h(px(28.)).px_2().gap_6().items_center().justify_between().rounded(px(theme::CTRL))
                    .when(!menu_tip(label).is_empty(), |d| d.tooltip(crate::tip(menu_tip(label))))
                    .when(off, |d| d.text_color(p.fg_dim.opacity(0.6)))
                    .when(!off, |d| d.cursor_pointer().hover(|d| d.bg(p.hover)).active(|d| d.bg(p.border)).on_click(cx.listener(move |t, _, w, cx| t.do_act(act, w, cx))))
                    .child(h_flex().gap_2().child(div().w(px(12.)).child(if checked { "✓" } else { "" })).child(label))
                    .child(div().text_xs().text_color(p.fg_dim).child(keys(hint)))
                    .into_any_element()
            }));
        // two absolute siblings wrapped in a zero-size host so the caller still gets one Div
        div().absolute().top_0().left_0().child(main).child(sub)
    }

    /// Layout of the optional tree columns for the current sidebar width: (bit, label, width). Narrow sidebars drop the
    /// right-most enabled columns first so the name never gets squeezed below ~110px.
    fn tree_cols(&self) -> Vec<(u8, &'static str, f32)> {
        let all = [(1u8, "Size", 54.0f32), (2, "Modified", 94.0), (4, "Created", 94.0), (8, "Type", 64.0)];
        let mut v: Vec<_> = all.into_iter().filter(|c| self.cols & c.0 != 0).collect();
        let need = |v: &Vec<(u8, &'static str, f32)>| v.iter().map(|c| c.2 + 8.0).sum::<f32>();
        while !v.is_empty() && self.sidebar_w - 30.0 - need(&v) < 90.0 { v.pop(); }
        v
    }

    fn col_popup(&self, at: Point<Pixels>, p: Palette, cx: &mut Context<Self>) -> Div {
        let dark = self.mode.is_dark();
        let bg: Hsla = if dark { hsla(0., 0., 0.17, 1.) } else { hsla(0., 0., 0.98, 1.) };
        let items = [(1u8, "Size"), (2, "Modified"), (4, "Created"), (8, "Type")];
        div().absolute().top(at.y).left(at.x).occlude().min_w(px(160.)).p_1().rounded(px(RADIUS)).bg(bg)
            .border_1().border_color(p.border).text_sm().text_color(p.fg).flex().flex_col()
            .child(h_flex().h(px(28.)).px_2().items_center().text_xs().text_color(p.fg_dim).child("   Name"))
            .children(items.into_iter().map(|(b, l)| {
                let on = self.cols & b != 0;
                h_flex().id(("col", b as usize)).h(px(28.)).px_2().gap_2().items_center().rounded(px(theme::CTRL)).cursor_pointer()
                    .hover(|d| d.bg(p.hover)).active(|d| d.bg(p.border))
                    .tooltip(crate::tip(format!("Show or hide the {l} column in the file tree")))
                    .on_click(cx.listener(move |t, _, _, cx| { t.cols ^= b; cx.notify(); }))
                    .child(div().w(px(12.)).child(if on { "✓" } else { "" })).child(l)
            }))
    }

    /// Files | Search | Git segmented control at the top of the sidebar (Win11 pill, merged with the sidebar).
    fn side_switch(&self, p: Palette, search_mode: bool, changes_mode: bool, cx: &mut Context<Self>) -> Div {
        let dark = self.mode.is_dark();
        let hover = if dark { hsla(0., 0., 1., 0.09) } else { hsla(0., 0., 0., 0.07) };
        let seg_bg = if dark { hsla(0., 0., 1., 0.06) } else { hsla(0., 0., 0., 0.05) };
        let sel = if dark { hsla(0., 0., 1., 0.10) } else { hsla(0., 0., 1., 0.95) };
        let n = self.changes.len();
        let mut tabs: Vec<(&'static str, String, bool)> = vec![("st-files", "Files".into(), !search_mode && !changes_mode), ("st-search", "Search".into(), search_mode && !changes_mode)];
        if self.git_root.is_some() { tabs.push(("st-changes", if n > 0 { format!("Git ({n})") } else { "Git".into() }, changes_mode)); }
        let seg = h_flex().w_full().h(px(30.)).bg(seg_bg).border_b_1().border_color(p.border).children(tabs.into_iter().enumerate().map(|(i, (id, label, on))| {
            div().id(id).flex_1().h_full().flex().items_center().justify_center().text_sm().text_color(if on { p.fg } else { p.fg_dim })
                .border_b_2().border_color(if on { p.accent } else { gpui_kit::transparent_black() })
                .when(on, |d| d.bg(sel)).when(!on, |d| d.hover(move |d| d.bg(hover))).cursor_pointer()
                .tooltip(crate::tip(match i { 0 => "Files: browse the open folder as a tree", 1 => "Search: find text in every file of the open folder (Ctrl+Shift+F)", _ => "Git: working changes, branches and commit history of this repository (viewing only; nothing is checked out)" }))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.menu = None;
                    match i {
                        0 => { this.side_search = false; this.side_changes = false; this.find_active = false; }
                        1 => { this.side_search = true; this.side_changes = false; this.find_active = true; this.find.focus = FF::Q; }
                        _ => { this.side_changes = true; this.find_active = false; this.refresh_git(cx); }
                    }
                    cx.notify();
                }))
        }));
        div().w_full().flex_none().child(seg)
    }

    /// Title-bar row: [icon] [hamburger] [tabs...] [drag gap] [caption buttons].
    fn title_bar(&self, p: Palette, cx: &mut Context<Self>) -> TitleBar {
        let dark = self.mode.is_dark();
        let hover = if dark { hsla(0., 0., 1., 0.09) } else { hsla(0., 0., 0., 0.07) };
        let none = hsla(0., 0., 0., 0.);
        let cellb = self.menu_b[0].clone();
        let open = self.menu.is_some();
        // everything interactive inside the bar must occlude, else the hit test returns the caption (drag) area
        let ham = div().id("hamburger").occlude().relative().w(px(32.)).h(px(28.)).flex_none().flex().flex_col().items_center().justify_center().gap(px(3.)).rounded(px(theme::CTRL))
            .bg(if open { hover } else { none }).hover(move |d| d.bg(hover)).cursor_pointer()
            .child(canvas(move |b, _, _| cellb.set(b), |_, _, _, _| {}).absolute().size_full())
            .tooltip(crate::tip("Main menu: File, Edit, View, Git, Terminal, Help"))
            .children((0..3).map(|_| div().w(px(14.)).h(px(1.5)).rounded_full().bg(p.fg)))
            .on_click(cx.listener(|t, _, _, cx| { t.menu = if t.menu.is_some() { None } else { Some(HAM) }; cx.notify(); }));
        let (ticon, tname, tnext) = match self.pref {
            None => ("nib/theme-auto.svg", "System", "Light"),
            Some(false) => ("icons/sun.svg", "Light", "Dark"),
            Some(true) => ("icons/moon.svg", "Dark", "System"),
        };
        let tip: SharedString = format!("Theme: {tname} (click for {tnext})").into();
        let theme_btn = div().id("theme-btn").occlude().w(px(30.)).h(px(26.)).flex_none().flex().items_center().justify_center().rounded(px(theme::CTRL)).cursor_pointer()
            .hover(move |d| d.bg(hover)).active(|d| d.bg(p.border))
            .tooltip(move |_, cx| cx.new(|_| Tip(tip.clone())).into())
            .child(svg().path(ticon).w(px(16.)).h(px(16.)).text_color(p.fg))
            .on_click(cx.listener(|this, _, w, cx| this.cycle_theme(w, cx)));
        let tabs = self.focus_tab_ixs().into_iter().map(|i| {
            let t = &self.tabs[i];
            let on = i == self.active;
            let dirty = matches!(&t.buf, Buf::Edit(e) if e.dirty());
            let gname = SharedString::from(format!("tab{i}"));
            let g2 = gname.clone();
            let g3 = gname.clone();
            h_flex().id(("tab", i)).group(gname).occlude().h(px(32.)).min_w(px(56.)).max_w(px(180.)).flex_none().pl_3().pr_1().gap_1().items_center().rounded_t(px(8.)).text_sm().cursor_pointer()
                .bg(if on { p.tab_active } else { none })
                .text_color(if on { p.fg } else { p.fg_dim })
                .when(!on, |d| d.hover(|d| d.bg(p.hover)).active(|d| d.bg(p.border)))
                .tooltip(crate::tip(if t.path.as_os_str().is_empty() { format!("{}", t.name) } else { format!("{} - middle-click closes, right-click for more", t.path.display()) }))
                .on_click(cx.listener(move |this, _, _, cx| { this.menu = None; this.activate(i, cx) }))
                .on_mouse_up(MouseButton::Middle, cx.listener(move |this, _, _, cx| { this.request_close(i, cx); cx.stop_propagation(); }))
                .on_mouse_down(MouseButton::Right, cx.listener(move |this, ev: &MouseDownEvent, _, cx| { this.tab_menu_open(i, ev.position, cx); cx.stop_propagation(); }))
                .child(icon_img(fileicons::file_id(&name_of(&t.path))).w(px(14.)).h(px(14.)))
                .child(div().flex_1().min_w_0().truncate().child(t.name.clone()))
                .child(div().id(("x", i)).relative().w(px(18.)).h(px(18.)).flex_none().flex().items_center().justify_center().rounded(px(4.)).text_xs()
                    .text_color(p.fg_dim)
                    .hover(|d| d.bg(p.border).text_color(p.fg))
                    .tooltip(crate::tip(if dirty { "Close tab (asks to save its unsaved changes)" } else { "Close tab (Ctrl+W)" }))
                    .on_click(cx.listener(move |this, _, _, cx| { this.request_close(i, cx); cx.stop_propagation(); }))
                    .child(div().absolute().when(!on, |d| d.invisible()).group_hover(g2, |d| d.visible()).child("×"))
                    .when(dirty, |d| d.child(div().absolute().size_full().flex().items_center().justify_center().bg(if on { p.tab_active } else { none })
                        .rounded(px(4.)).text_color(p.fg).group_hover(g3, |d| d.invisible()).child("●"))))
        });
        // Tab strip: scrolls horizontally inside its own clipped region, so it can never reach the caption buttons.
        let ixs = self.focus_tab_ixs();
        let seen = (self.tabs.get(self.active).map(|t| t.id).unwrap_or(0), ixs.len());
        if self.tab_seen.get() != seen {
            self.tab_seen.set(seen);
            if let Some(pos) = ixs.iter().position(|i| *i == self.active) { self.tab_scroll.scroll_to_item(pos); }
        }
        let strip = h_flex().id("tabstrip").min_w_0().h_full().flex_shrink(1.).flex_grow(0.).gap_0p5().items_end().overflow_x_scroll().track_scroll(&self.tab_scroll)
            .on_scroll_wheel(cx.listener(|this, ev: &ScrollWheelEvent, _, cx| {
                let d = ev.delta.pixel_delta(px(24.));
                if d.y.abs() > d.x.abs() {
                    let mut o = this.tab_scroll.offset();
                    let max = this.tab_scroll.max_offset().x;
                    o.x = (o.x + d.y).clamp(-max, px(0.));
                    this.tab_scroll.set_offset(o);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .children(tabs);
        let list_btn = div().id("tab-list-btn").occlude().w(px(26.)).h(px(26.)).mb(px(3.)).flex_none().flex().items_center().justify_center().rounded(px(theme::CTRL)).cursor_pointer()
            .when(self.qs.is_some(), |d| d.bg(hover)).hover(move |d| d.bg(hover)).active(|d| d.bg(p.border))
            .tooltip(|_, cx| cx.new(|_| Tip("Go to open tab or file (Ctrl+P)".into())).into())
            .child(svg().path("icons/chevron-down.svg").w(px(14.)).h(px(14.)).text_color(p.fg))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| { this.qs_toggle(cx); cx.stop_propagation(); }));
        TitleBar::new().child(
            h_flex().w(px(0.)).flex_basis(px(0.)).flex_grow(1.).flex_shrink(1.).min_w_0().h_full().overflow_hidden().gap_1().items_end().pl_1()
                .child(div().h_full().flex().items_center().gap_1().flex_none()
                    .child(img(self.icon.clone()).w(px(16.)).h(px(16.)).flex_none().mx_1())
                    .child(ham))
                .child(strip)
                .child(list_btn)
                // small empty draggable gap (not occluded) before the caption buttons; also stretches when there are no tabs
                .child(div().h_full().flex_1().min_w(px(24.)))
                .child(div().h_full().flex().items_center().flex_none().child(theme_btn)),
        )
    }

    fn dialog_view(&self, p: Palette, win_h: f32, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let d = self.dialog.as_ref()?;
        if let Dialog::Share(sh) = d { return Some(self.share_view(sh, p, win_h, cx)); }
        let (title, body, mode) = match d {
            Dialog::Share(_) => unreachable!(),
            Dialog::Msg(t, b) => (t.clone(), b.clone(), 0),
            Dialog::Assoc(b, ..) => ("Default editor".to_string(), b.clone(), 8),
            Dialog::Busy(t, b) => (t.clone(), b.clone(), 3),
            Dialog::Purge => (format!("Delete all {} data?", branding::APP_NAME), format!("This removes the right-click menu, the PATH entry, the file types, every {} setting and log, running web shares and the portable Git {} downloaded. Only the program file stays. It cannot be undone.", branding::APP_NAME, branding::APP_NAME), 1),
            Dialog::GetGit => ("Git is not installed".to_string(), format!("{} needs git for changes, diffs, blame and commits.\nDownload portable Git: official MinGit {} (about {} MB) from github.com, SHA-256 checked, unpacked to {}. Nothing is installed system-wide; \"Delete all data\" removes it.\nInstall with winget: Git for Windows for the whole computer (Windows asks for admin rights). Also used when the download fails.",
                branding::APP_NAME, nib_web::gitbin::MINGIT_VERSION, nib_web::gitbin::download_mb(), nib_web::gitbin::install_target().map(|p| p.display().to_string()).unwrap_or_else(|e| e)), 7),
            Dialog::Trash(path, is_dir, dirty) => (format!("Move '{}' to the {}?", name_of(path), fsys::TRASH),
                format!("{}\nYou can restore it from the {}.{}", if *is_dir { "The folder and everything in it will be moved." } else { "The file will be moved." }, fsys::TRASH,
                    if *dirty > 0 { format!("\n{dirty} open tab{} with unsaved changes will be closed and those changes lost.", if *dirty == 1 { "" } else { "s" }) } else { String::new() }), 4),
            Dialog::ReplaceAll(n, f, t) => (format!("Replace {n} match{} in {f} file{}?", if *n == 1 { "" } else { "es" }, if *f == 1 { "" } else { "s" }),
                format!("Every match listed will be replaced with '{}'.
{}Matches that changed since the search are skipped and reported. Files on disk are rewritten at once and cannot be undone from Nib.", self.find.r.text,
                    if *t > 0 { format!("{t} file{} open in a tab will be edited in the tab (undoable with Ctrl+Z, not saved yet).
", if *t == 1 { " is" } else { "s are" }) } else { String::new() }), 9),
            Dialog::Link(u) => ("Open this link in your browser?".to_string(), u.clone(), 5),
            Dialog::Scripts(_) => ("Run this page's scripts?".to_string(), "Runs this page's JavaScript in an isolated sandbox with no access to your files, but outbound network traffic cannot be fully ruled out.".to_string(), 6),
            Dialog::Discard(path, k) => (format!("Discard changes in {path}?"), if *k == git::Kind::Untracked { "The untracked file will be deleted. This cannot be undone.".to_string() } else { "Unstaged changes in this file are lost. This cannot be undone.".to_string() }, 2),
        };
        let mut row = h_flex().gap_2().justify_end();
        if mode == 3 {
        } else if mode == 8 {
            let (reg, blocked) = match &self.dialog { Some(Dialog::Assoc(_, r, b)) => (*r, *b), _ => (false, false) };
            if reg { row = row.child(small_btn("dl-unassoc", "Undo", false, p).tooltip(crate::tip("Remove the file-type associations Nib registered and restore the previous defaults")).px_3().on_click(cx.listener(|t, _, _, cx| { t.dialog = None; t.assoc_job(true, cx); cx.notify(); }))); }
            if blocked { row = row.child(small_btn("dl-settings", &format!("Open {}", fsys::SETTINGS), false, p).tooltip(crate::tip(format!("Open {} > Default apps to finish choosing Nib", fsys::SETTINGS))).px_3().on_click(cx.listener(|t, _, _, cx| { if !assoc::open_settings() { t.dialog = Some(Dialog::Msg("Default editor".into(), format!("Could not open {}.", fsys::SETTINGS))); } cx.notify(); }))); }
            row = row.child(small_btn("dl-ok", "OK", true, p).tooltip(crate::tip("Close this message")).px_3().on_click(cx.listener(|t, _, _, cx| { t.dialog = None; cx.notify(); })));
        } else if mode == 7 {
            row = row.child(small_btn("dl-cancel", "Cancel", false, p).tooltip(crate::tip("Close this dialog and do nothing")).px_3().on_click(cx.listener(|t, _, _, cx| { t.dialog = None; cx.notify(); })))
                .child(small_btn("dl-winget", "Install with winget", false, p).tooltip(crate::tip("Install Git for Windows for the whole computer with winget; Windows asks for admin rights")).px_3().on_click(cx.listener(|t, _, _, cx| { t.get_git(true, cx); cx.notify(); })))
                .child(small_btn("dl-ok", "Download portable Git", true, p).tooltip(crate::tip("Download MinGit from github.com (SHA-256 checked) next to Nib; nothing is installed system-wide")).px_3().on_click(cx.listener(|t, _, _, cx| { t.get_git(false, cx); cx.notify(); })));
        } else if mode != 0 {
            row = row.child(small_btn("dl-cancel", "Cancel", false, p).tooltip(crate::tip("Close this dialog and do nothing")).px_3().on_click(cx.listener(|t, _, _, cx| { t.dialog = None; cx.notify(); })))
                .child(small_btn("dl-ok", match mode { 1 => "Delete all data", 4 => fsys::TRASH_BTN, 5 => "Open", 6 => "Run scripts", 9 => "Replace all", _ => "Discard" }, true, p).tooltip(crate::tip(match mode { 1 => "Remove every Nib setting, log, menu entry and PATH entry; cannot be undone", 4 => fsys::TRASH_BTN_TIP, 5 => "Open the link in your default browser", 6 => "Run this page's JavaScript in an isolated sandbox", 9 => "Replace every listed match now; open tabs are edited undoably, other files are rewritten on disk", _ => "Discard the changes to this file; cannot be undone" })).px_3().on_click(cx.listener(|t, _, _, cx| {
                    match t.dialog.clone() { Some(Dialog::ReplaceAll(..)) => { t.dialog = None; t.confirm_replace_all(cx); } Some(Dialog::Scripts(id)) => { t.dialog = None; t.wv_set_scripts(id, true, cx); } Some(Dialog::Link(u)) => { t.dialog = None; if !preview::open_url(&u) { t.dialog = Some(Dialog::Msg("Open link".into(), "Could not open the link.".into())); } } Some(Dialog::Discard(p, k)) => { t.dialog = None; t.discard_file(&p, k, cx); } Some(Dialog::Trash(p, ..)) => { t.dialog = None; t.trash_run(p, cx); } _ => t.do_purge() }
                    cx.notify();
                })));
        } else {
            row = row.child(small_btn("dl-ok", "OK", true, p).tooltip(crate::tip("Close this message")).px_3().on_click(cx.listener(|t, _, _, cx| { t.dialog = None; cx.notify(); })));
        }
        Some(modal("dialog", 440., p, |c| c
            .child(div().text_sm().text_color(p.fg).child(title))
            // Body scrolls when taller than the window (card max = window - title bar - margins); title and buttons stay fixed.
            .child(div().id("dialog-body").max_h(px((win_h - 34.0 - 48.0 - 130.0).max(60.0))).overflow_y_scroll().flex_none().text_xs().text_color(p.fg_dim)
                .children(body.lines().map(|l| div().child(l.to_string())).collect::<Vec<_>>()))
            .child(row)))
    }
}

// ---------------- small UI helpers ----------------
/// Width of the caption buttons at the right of the title bar that a modal leaves free: Windows 3 x 46 px (native),
/// Linux 3 x 34 px (drawn by the title bar when the window is client-decorated), macOS none (traffic lights are on the left).
const CAPTION_W: f32 = if cfg!(windows) { 138. } else if cfg!(target_os = "macos") { 0. } else { 102. };

/// Full-window modal: dim scrim over everything (caption buttons stay reachable), centered rounded card.
pub(crate) fn modal(id: &'static str, width: f32, p: Palette, f: impl FnOnce(Div) -> Div) -> Stateful<Div> {
    let dim = rgba(0x00000066);
    div().id(id).absolute().inset_0()
        // Title-bar strip: occluded so tabs/menus can't be clicked; the caption buttons (CAPTION_W) stay free.
        .child(div().id((id, 2usize)).absolute().top_0().left_0().right(px(CAPTION_W)).h(px(34.)).occlude().bg(dim))
        .child(div().absolute().top_0().right_0().w(px(CAPTION_W)).h(px(34.)).bg(dim))
        .child(div().id((id, 1usize)).absolute().top(px(34.)).left_0().right_0().bottom_0().occlude().flex().items_center().justify_center().bg(dim)
            .child(f(v_flex().w(px(width)).p_4().gap_3().rounded(px(theme::RADIUS + 4.0)).bg(p.panel).border_1().border_color(p.border).shadow_lg())))
}

pub(crate) fn input_box(inp: &LineInput, active: bool, p: Palette, placeholder: &str) -> Div {
    div().h(px(28.)).px_2().flex().flex_1().min_w_0().items_center().rounded(px(theme::CTRL)).bg(p.editor)
        .border_1().border_color(if active { p.accent } else { p.border }).text_sm().overflow_hidden().whitespace_nowrap().cursor_text()
        .child(input::text_row(inp, active, p, 15., Some(placeholder)))
}

/// Icon `Image` for an icon id (decoded once per id, see fileicons.rs), 16 px.
pub(crate) fn icon_img(id: u16) -> Img { img(fileicons::image(id)).w(px(16.)).h(px(16.)).flex_none() }

/// Chevron (collapsed = right, expanded = down), 14 px.
pub(crate) fn chev(open: bool, c: Hsla) -> Svg {
    svg().path(if open { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" }).w(px(14.)).h(px(14.)).flex_none().text_color(c)
}

const COLLAPSE_ALL_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 22v-6M12 8V2M4 12H2M10 12H8M16 12h-2M22 12h-2m-7 7-3-3-3 3m6-14-3 3-3-3"/></svg>"#;

const THEME_AUTO_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><path d="M12 18a6 6 0 0 0 0-12v12z"/></svg>"#;

const GIT_BRANCH_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="6" x2="6" y1="3" y2="15"/><circle cx="18" cy="6" r="3"/><circle cx="6" cy="18" r="3"/><path d="M18 9a9 9 0 0 1-9 9"/></svg>"#;

/// gpui-kit's embedded Lucide set plus the glyphs it lacks (collapse all = Lucide "fold-vertical", git-branch; ISC).
struct NibAssets;
impl AssetSource for NibAssets {
    fn load(&self, path: &str) -> Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if path == "nib/theme-auto.svg" { return Ok(Some(std::borrow::Cow::Borrowed(THEME_AUTO_SVG))); }
        if path == "nib/collapse-all.svg" { return Ok(Some(std::borrow::Cow::Borrowed(COLLAPSE_ALL_SVG))); }
        if path == "nib/git-branch.svg" { return Ok(Some(std::borrow::Cow::Borrowed(GIT_BRANCH_SVG))); }
        gpui_kit::assets::Assets.load(path)
    }
    fn list(&self, path: &str) -> Result<Vec<SharedString>> { gpui_kit::assets::Assets.list(path) }
}

fn git_code_tip(c: char, dir: bool) -> &'static str {
    if dir { return "This folder contains files with git changes"; }
    match c { 'M' => "Modified: this file has changes not yet committed", 'A' => "Added: new file staged for the next commit", 'D' => "Deleted from the working tree", 'U' => "Untracked: git does not know this file yet", '!' => "Merge conflict: resolve it before committing", _ => "Git status of this file" }
}

fn status_tip(s: &str) -> &'static str {
    if s.starts_with("Ln ") { "Cursor position: line and column" }
    else if s.ends_with("lines selected") { "Number of lines selected" }
    else if s.ends_with("selected") { "Number of characters selected" }
    else if s.starts_with("Indexing") { "Building the line index of this large file; position shows when ready" }
    else if s.ends_with("tables") { "Number of tables in this database" }
    else if s.ends_with(" B") || s.ends_with("KB") || s.ends_with("MB") || s.ends_with("GB") { "File size" }
    else { "Status of the active view" }
}

fn menu_tip(label: &str) -> &'static str {
    match label {
        "Open File…" => "Open a file in a new tab",
        "Open Folder…" => "Choose a folder to browse in the sidebar and use as the workspace",
        "Save" => "Save the active file (Ctrl+S)",
        "Save All" => "Save every open file that has unsaved changes",
        "Close Tab" => "Close the active tab; asks first if it has unsaved changes (Ctrl+W)",
        "Compare Files…" => "Pick two files and open a side-by-side compare tab",
        "Compare Active File With…" => "Pick a file to compare with the active tab",
        "Share over web…" => "Serve the open folder read-only to a phone or browser through a secret link",
        "Exit" => "Quit Nib; asks first if files have unsaved changes",
        "Find" => "Find text in the active file (Ctrl+F)",
        "Replace" => "Find and replace in the active file (Ctrl+H)",
        "Find in Files" => "Search every file of the open folder (Ctrl+Shift+F)",
        "Go to Tab / File…" => "Jump to an open tab or any file by name (Ctrl+P)",
        "Go to Line…" => "Jump to a line number in the active file (Ctrl+G)",
        "Theme: System" => fsys::THEME_SYSTEM_TIP,
        "Theme: Light" => "Always use the light theme",
        "Theme: Dark" => "Always use the dark theme",
        "Column: Size" => "Show or hide the Size column in the file tree",
        "Column: Modified" => "Show or hide the Modified column in the file tree",
        "Column: Created" => "Show or hide the Created column in the file tree",
        "Column: Type" => "Show or hide the Type column in the file tree",
        "Split Editor Right" => "Show the active file in a second pane on the right (Ctrl+\\)",
        "Close Pane / Join" => "Close the focused pane and merge it into its neighbour",
        "Focus Next Pane" => "Move keyboard focus to the next pane (Ctrl+K Ctrl+Right)",
        "Show Changes" => "Open the list of changed files of this git repository in the sidebar",
        "Refresh" => "Re-read the git status of the repository",
        "Toggle line blame (inline)" => "Show or hide git blame (author, date) after the current line",
        "Toggle blame gutter" => "Show or hide git blame for every line beside the line numbers",
        "Hide Terminal" => "Hide the built-in terminal panel (Ctrl+`)",
        "Show Terminal" => "Show the built-in terminal panel (Ctrl+`)",
        "Split Terminal" => "Add a terminal pane beside the active one (Ctrl+Shift+5)",
        "New Terminal" => "Open another terminal tab in the panel (Ctrl+Shift+`)",
        "Install right-click menu" => "Add Open with Nib to the Explorer right-click menu",
        "Remove right-click menu" => "Remove the Nib entry from the Explorer right-click menu",
        "Add to PATH" => "Add Nib's folder to your user PATH so the nib command works in any terminal",
        "Remove from PATH" => "Remove Nib's folder from your user PATH",
        "Default Editor for Code Files…" => "Make Nib the default app for code and text file types",
        "Delete all data…" => "Remove everything Nib wrote (menu entries, PATH, settings, logs); asks to confirm",
        "About" => "Show the version, licences and install status",
        "Get Git…" => "Download or install Git; Nib needs it for changes, diffs and blame",
        _ => "",
    }
}

/// Plain text tooltip.
/// The shortcut modifier: Cmd on macOS, Ctrl elsewhere (the terminal keeps real Ctrl).
pub(crate) fn cmd(m: &Modifiers) -> bool { if cfg!(target_os = "macos") { m.platform } else { m.control && !m.alt } }

/// Shortcut text for the platform: "Ctrl+" becomes "Cmd+" on macOS.
/// Terminal shortcuts (backtick, Ctrl+Shift+5) keep the real Ctrl key on macOS, so their hints stay "Ctrl+".
pub(crate) fn keys(s: &str) -> String {
    if cfg!(target_os = "macos") && !s.contains('`') && !s.contains("Ctrl+Shift+5") { s.replace("Ctrl+", "Cmd+") } else { s.to_string() }
}

struct Tip(SharedString);

/// Tooltip builder for `.tooltip(tip("..."))` on any element with an `.id(..)`.
pub(crate) fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text: SharedString = keys(&text.into()).into();
    move |_, cx| cx.new(|_| Tip(text.clone())).into()
}
impl Render for Tip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(if gpui_kit::component::Theme::global(cx).mode.is_dark() { ThemeMode::Dark } else { ThemeMode::Light });
        div().m_2().px_2().py_1().rounded(px(theme::CTRL)).bg(p.panel).border_1().border_color(p.border).text_xs().text_color(p.fg).child(self.0.clone())
    }
}

/// 20 px icon button used in the hover actions of folder-search rows.
fn row_action(id: impl Into<ElementId>, icon: &'static str, p: Palette) -> Stateful<Div> {
    div().id(id).w(px(20.)).h(px(20.)).flex().flex_none().items_center().justify_center().rounded(px(4.)).cursor_pointer()
        .hover(|d| d.bg(p.border)).child(svg().path(icon).size(px(14.)).text_color(p.fg))
}

fn small_btn(id: impl Into<ElementId>, label: &str, on: bool, p: Palette) -> Stateful<Div> {
    div().id(id).h(px(24.)).min_w(px(24.)).px_1().flex().flex_none().items_center().justify_center().rounded(px(theme::CTRL)).text_xs().cursor_pointer()
        .text_color(if on { p.fg } else { p.fg_dim })
        .border_1().border_color(if on { p.accent } else { gpui_kit::transparent_black() })
        .when(on, |d| d.bg(p.selection))
        .when(!on, |d| d.hover(|d| d.bg(p.hover)).active(|d| d.bg(p.border)))
        .when(on, |d| d.hover(|d| d.bg(p.selection.opacity(0.85))).active(|d| d.bg(p.selection.opacity(0.7))))
        .child(label.to_string())
}

impl Render for Nib {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focused_once { self.focused_once = true; w.focus(&self.focus, cx); }
        // macOS: the platform may only veto Dock / logout Quit while something is unsaved (every edit or save repaints).
        #[cfg(target_os = "macos")]
        gpui_macos::set_quit_needs_confirm(self.tabs.iter().any(|t| matches!(&t.buf, Buf::Edit(e) if e.dirty())));
        if self.cw == 0.0 {
            let ts = cx.text_system();
            let fid = ts.resolve_font(&font(theme::mono_font()));
            self.cw = ts.advance(fid, px(FONT_PX), 'M').map(|s| f32::from(s.width)).unwrap_or(8.1);
        }
        let p = palette(self.mode);
        self.vp_w = f32::from(w.viewport_size().width);
        self.vp_h = f32::from(w.viewport_size().height);
        {
            let ts = cx.text_system();
            let fid = ts.resolve_font(&font(theme::mono_font()));
            self.tcw = ts.advance(fid, px(term::FONT), 'M').map(|s| f32::from(s.width)).unwrap_or(7.8);
        }
        let panel = |bg: Hsla| div().bg(bg).overflow_hidden();
        let cell = move |w: f32| div().w(px(w)).flex_none().text_xs().text_color(p.fg_dim).truncate();

        // ---- sidebar: explorer tree or folder search ----
        let root_name = self.root.as_ref().map(|r| name_of(r).to_uppercase()).unwrap_or_else(|| "EXPLORER".into());
        let search_mode = self.side_search;
        let body: AnyElement = if search_mode {
            self.folder_search_view(p, cx).into_any_element()
        } else if self.root.is_none() {
            let primary = div().id("es-folder").h(px(30.)).w_full().flex().items_center().justify_center().rounded(px(theme::CTRL)).bg(p.accent).text_color(rgb(0xffffff)).text_sm().cursor_pointer()
                .hover(|d| d.opacity(0.9)).active(|d| d.opacity(0.8)).child("Open Folder")
                .tooltip(crate::tip("Choose a folder to browse in the sidebar and use as the workspace"))
                .on_click(cx.listener(|this, _, w, cx| this.do_act(Act::OpenFolder, w, cx)));
            let secondary = div().id("es-file").h(px(30.)).w_full().flex().items_center().justify_center().rounded(px(theme::CTRL)).border_1().border_color(p.border).text_color(p.fg).text_sm().cursor_pointer()
                .hover(|d| d.bg(p.hover)).active(|d| d.bg(p.border)).child("Open File")
                .tooltip(crate::tip("Open a single file in a new tab"))
                .on_click(cx.listener(|this, _, w, cx| this.do_act(Act::OpenFile, w, cx)));
            v_flex().size_full().px_4().pt_6().gap_3()
                .child(div().text_sm().text_color(p.fg_dim).child("You have not opened a folder yet."))
                .child(v_flex().gap_2().child(primary).child(secondary)).into_any_element()
        } else {
            let dark = self.mode.is_dark();
            let guide = if dark { hsla(0., 0., 1., 0.11) } else { hsla(0., 0., 0., 0.11) };
            let guide_on = if dark { hsla(0., 0., 1., 0.34) } else { hsla(0., 0., 0., 0.36) };
            let list = uniform_list("tree", self.rows.len(), cx.processor(move |this: &mut Nib, range: std::ops::Range<usize>, _w, cx| {
                let cols = this.tree_cols();
                // folder whose indent guide is highlighted: the selected folder, or the folder of the selected / active file
                let act_file = this.tabs.get(this.active).filter(|t| t.diff.is_none()).map(|t| t.path.clone());
                let sel_is_dir = |s: &PathBuf| {
                    let mut c = this.sel_dir.borrow_mut();
                    match &*c { Some((p, d)) if p == s => *d, _ => { let d = s.is_dir(); *c = Some((s.clone(), d)); d } }
                };
                let act_dir = this.selected.as_ref().and_then(|s| if sel_is_dir(s) { Some(s.clone()) } else { s.parent().map(|p| p.to_path_buf()) })
                    .or_else(|| act_file.as_ref().and_then(|f| f.parent().map(|p| p.to_path_buf())));
                range.filter_map(|ix| {
                    let row = this.rows.get(ix)?.clone();
                    let edit_here = this.tedit.as_ref().filter(|e| row.ph || matches!(&e.kind, EditKind::Rename(p) if *p == row.path)).cloned();
                    let sel = this.selected.as_ref() == Some(&row.path) && !row.ph;
                    let is_act = !row.is_dir && act_file.as_ref() == Some(&row.path);
                    let code = this.git_root.as_ref().and_then(|g| row.path.strip_prefix(g).ok()).and_then(|r| {
                        let k = r.to_string_lossy().replace('\\', "/");
                        (if row.is_dir { this.dots.get(&k) } else { this.deco.get(&k) }).copied()
                    });
                    let dim = row.is_dir && matches!(row.name.as_str(), ".git" | "node_modules" | "target");
                    let name_c = match code { Some(c) => rgb(git::color(c, dark)).into(), None if dim => p.fg_dim, None => p.fg };
                    let guides = (0..row.depth).map(|l| {
                        let anc = row.path.ancestors().nth(row.depth - l);
                        let on = act_dir.is_some() && anc == act_dir.as_deref();
                        div().absolute().left(px(6.0 + l as f32 * 14.0 + 7.0)).top_0().bottom_0().w(px(1.)).bg(if on { guide_on } else { guide })
                    });
                    let (rpath, rdir) = (row.path.clone(), row.is_dir);
                    let (cpath, cdir) = (row.path.clone(), row.is_dir);
                    let editing = edit_here.is_some();
                    Some(h_flex().id(("row", ix)).relative().w_full().h(px(24.)).mx_1().pr_2().gap_2().items_center().rounded(px(6.)).text_sm()
                        .text_color(p.fg).when(!editing, |d| d.cursor_pointer())
                        .when(sel, |d| d.bg(p.selection))
                        .when(!sel && !editing, |d| d.hover(|d| d.bg(p.hover)).active(|d| d.bg(p.border)))
                        .when(!editing, |d| d.on_click(cx.listener(move |this, _, _, cx| {
                            // by path, not index: rows can shift between mouse down and up
                            let Some(ix) = this.rows.iter().position(|r| r.path == cpath) else { return };
                            this.tree_focus = true; this.find_active = false;
                            if cdir { this.selected = Some(cpath.clone()); this.toggle_dir(ix, cx); } else { this.open_file(cpath.clone(), cx); }
                        })))
                        .when(!editing, |d| d.on_mouse_down(MouseButton::Right, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            this.open_tree_menu(ev.position, Some((rpath.clone(), rdir)), cx);
                            cx.stop_propagation();
                        })))
                        .when(editing, |d| d.on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.stop_propagation()))
                            .on_mouse_down(MouseButton::Right, cx.listener(|_, _, _, cx| cx.stop_propagation())))
                        .children(guides)
                        .when(is_act, |d| d.child(div().absolute().left(px(-2.)).top(px(5.)).w(px(3.)).h(px(14.)).rounded_full().bg(p.accent)))
                        .child(h_flex().flex_1().min_w_0().items_center().gap(px(4.)).pl(px(6.0 + row.depth as f32 * 14.0))
                            .child(div().w(px(14.)).h(px(14.)).flex_none().children(row.is_dir.then(|| chev(row.expanded, p.fg_dim)))) 
                            .child(match &edit_here { Some(e) if row.ph => Nib::tree_icon_for_input(e), _ => icon_img(fileicons::icon_id(&row.name, row.is_dir, row.expanded)) })
                            .child(match &edit_here { Some(e) => Nib::tree_input(e, p).into_any_element(), None => div().min_w_0().truncate().text_color(name_c).child(row.name.clone()).into_any_element() }))
                        .children(cols.iter().filter(|_| !row.ph).map(|&(b, _, wd)| match b {
                            1 => cell(wd).text_right().child(if row.is_dir { String::new() } else { fmt_size(row.size) }),
                            2 => cell(wd).child(fmt_time(row.modified)),
                            4 => cell(wd).child(fmt_time(row.created)),
                            _ => cell(wd).child(if row.is_dir { "Folder".to_string() } else { match row.name.rsplit_once('.') { Some((n, e)) if !n.is_empty() => format!("{} file", e.to_uppercase()), _ => "File".into() } }),
                        }))
                        .child(div().id(("gst", ix)).w(px(14.)).flex_none().flex().items_center().justify_center().text_xs()
                            .when(code.is_some(), |d| d.tooltip(crate::tip(git_code_tip(code.unwrap_or(' '), row.is_dir))))
                            .children(code.map(|c| if row.is_dir { div().w(px(6.)).h(px(6.)).rounded_full().bg(rgb(git::color(c, dark))).into_any_element() }
                                else { div().text_color(rgb(git::color(c, dark))).child(c.to_string()).into_any_element() }))))
                }).collect::<Vec<_>>()
            })).size_full().track_scroll(&self.tree_scroll);
            let head = h_flex().id("tree-head").h(px(24.)).mx_1().pr(px(1.)).gap_2().items_center().flex_none().border_b_1().border_color(p.border).cursor_pointer()
                .tooltip(crate::tip("Column headers. Click or right-click to choose which columns show: Size, Modified, Created, Type"))
                .on_mouse_down(MouseButton::Right, cx.listener(|t, ev: &MouseDownEvent, _, cx| { t.menu = None; t.col_menu = Some(ev.position); cx.stop_propagation(); cx.notify(); }))
                .on_mouse_down(MouseButton::Left, cx.listener(|t, ev: &MouseDownEvent, _, cx| { t.menu = None; t.col_menu = if t.col_menu.is_some() { None } else { Some(ev.position) }; cx.stop_propagation(); cx.notify(); }))
                .child(div().flex_1().pl(px(6.0 + 14.0 + 4.0)).text_xs().text_color(p.fg_dim).child("Name"))
                .children(self.tree_cols().into_iter().map(|(b, l, wd)| { let c = cell(wd); if b == 1 { c.text_right().child(l) } else { c.child(l) } }));
            let tbtn = |id: &'static str, icon: &'static str| div().id(id).w(px(22.)).h(px(22.)).flex().flex_none().items_center().justify_center().rounded(px(4.)).cursor_pointer()
                .hover(|d| d.bg(p.hover)).active(|d| d.bg(p.border)).child(svg().path(icon).w(px(14.)).h(px(14.)).text_color(p.fg_dim));
            let title = h_flex().h(px(26.)).mx_1().pl_2().pr_1().gap_1().items_center().flex_none()
                .child(div().id("tree-title").flex_1().min_w_0().truncate().text_xs().text_color(p.fg_dim).tooltip(crate::tip(match &self.root { Some(r) => format!("Open folder: {}", r.display()), None => "No folder open".to_string() })).child(root_name.clone()))
                .child(tbtn("tt-refresh", "icons/refresh-cw.svg").tooltip(crate::tip("Refresh the file tree from disk")).on_click(cx.listener(|t, _, _, cx| t.refresh_tree(cx))))
                .child(tbtn("tt-collapse", "nib/collapse-all.svg").tooltip(crate::tip("Collapse all folders in the tree")).on_click(cx.listener(|t, _, _, cx| t.collapse_all(cx))));
            v_flex().size_full().child(title).child(head)
                .child(div().id("tree-body").relative().flex_1().min_h_0().pt_1().child(list).child(Scrollbar::vertical(&self.tree_scroll))
                    .on_mouse_down(MouseButton::Right, cx.listener(|this, ev: &MouseDownEvent, _, cx| { this.open_tree_menu(ev.position, None, cx); cx.stop_propagation(); })))
                .into_any_element()
        };
        let changes_mode = self.side_changes && self.git_root.is_some();
        let body = if changes_mode { self.git_tab_view(p, cx).into_any_element() } else { body };
        let sidebar = panel(p.side).w(px(self.sidebar_w)).flex_none().h_full().flex().flex_col().border_r_1().border_color(p.border)
            .child(self.side_switch(p, search_mode, changes_mode, cx)).child(div().flex_1().min_h_0().pt_1().child(body));
        let bar = self.title_bar(p, cx);
        {
            let tab = self.tabs.get(self.active);
            let name = tab.map(|t| t.name.clone()).or_else(|| self.root.as_ref().map(name_of));
            let title = match name { Some(n) => format!("{n} - {}", branding::APP_NAME), None => branding::APP_NAME.into() };
            if title != self.last_title { w.set_window_title(&title); self.last_title = title; }
        }

        // 5 px grab strip centred on the sidebar's 1 px right border (absolute, painted last so it wins the hit test)
        let handle = div().id("sb-handle").absolute().top_0().bottom_0().left(px(self.sidebar_w - 2.0)).w(px(5.)).cursor_col_resize()
            .tooltip(crate::tip("Drag to resize the sidebar"))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| { this.drag_sidebar = true; cx.stop_propagation(); cx.notify(); }));

        // ---- viewer / editor ----
        self.sync_mirrors();
        self.pv_tick(cx);
        self.sv_tick_all(cx);
        self.wv_prepare(w, cx);
        let tab = self.tabs.get(self.active);
        let mut st = panes::StatusInfo::default();
        let editor = self.panes_view(p, cx, &mut st);
        self.wv_finish(cx);
        let (mut status_left, status_right, lang_label) = (st.left, st.right, st.lang);
        if let Some(m) = self.tedit.as_ref().and_then(|e| e.err.clone()) { status_left = m; }
        let (eol, enc) = match tab.map(|t| &t.buf) {
            Some(Buf::Map(d)) => (if d.crlf { "CRLF" } else { "LF" }, "UTF-8"),
            Some(Buf::Edit(e)) => (if e.crlf { "CRLF" } else { "LF" }, e.enc.label()),
            _ => ("", ""),
        };
        let ro = matches!(tab.map(|t| &t.buf), Some(Buf::Map(d)) if d.size > EDIT_LIMIT);
        let confirm = self.confirm.and_then(|id| self.tab_ix(id).map(|i| (id, self.tabs[i].name.clone())));

        let term_open = self.term_open && !self.terms.is_empty();
        let right = v_flex().relative().flex_1().min_w_0().h_full().child(editor)
            .when(term_open, |d| d.child(self.term_view(p, cx)))
            .when(term_open, |d| d.child(div().id("term-handle").absolute().left_0().right_0().bottom(px(self.term_h - 2.0)).h(px(5.)).cursor_row_resize()
                .tooltip(crate::tip("Drag to resize the terminal"))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| { this.term_drag = true; cx.stop_propagation(); cx.notify(); }))));

        // ---- modal dialogs: full-window scrim + centered card ----
        let mut modals: Vec<Stateful<Div>> = vec![];
        if let Some((id, name)) = confirm {
            modals.push(modal("confirm-modal", 380., p, |c| c
                .child(div().text_sm().text_color(p.fg).child(format!("Save changes to {name} before closing?")))
                .child(div().text_xs().text_color(p.fg_dim).child("Your changes will be lost if you do not save them."))
                .child(h_flex().gap_2().justify_end()
                    .child(small_btn("cf-cancel", "Cancel", false, p).tooltip(crate::tip("Keep the tab open and go back to editing")).px_3().on_click(cx.listener(|this, _, _, cx| { this.confirm = None; cx.notify(); })))
                    .child(small_btn("cf-discard", "Don't save", false, p).tooltip(crate::tip("Close the tab and throw away its unsaved changes")).px_3().on_click(cx.listener(move |this, _, _, cx| { if let Some(i) = this.tab_ix(id) { this.close_tab(i, cx); } this.confirm = None; cx.notify(); })))
                    .child(small_btn("cf-save", "Save", true, p).tooltip(crate::tip("Save the file, then close the tab (Enter)")).px_3().on_click(cx.listener(move |this, _, _, cx| { if let Some(i) = this.tab_ix(id) { this.save_and_close(i, cx); } else { this.confirm = None; cx.notify(); } }))))));
        }
        if self.git_root.is_some() && self.git_trust.is_none() {
            modals.push(modal("trust-modal", 440., p, |c| c
                .child(div().text_sm().text_color(p.fg).child("Trust this folder to run git?"))
                .child(div().text_xs().text_color(p.fg_dim).child(format!("This folder is a git repository. Its settings can make git run programs on your computer. Only trust folders from a source you know. The choice is kept until {} is closed.", branding::APP_NAME)))
                .child(h_flex().gap_2().justify_end()
                    .child(small_btn("tr-no", "Not now", false, p).tooltip(crate::tip("Do not run git for this folder; changes, diffs and blame stay off until Nib restarts")).px_3().on_click(cx.listener(|this, _, _, cx| { this.git_trust = Some(false); cx.notify(); })))
                    .child(small_btn("tr-yes", "Trust and use git", true, p).tooltip(crate::tip("Allow git to run in this folder; its repository settings may start programs")).px_3().on_click(cx.listener(|this, _, _, cx| { this.git_trust = Some(true); this.refresh_git(cx); cx.notify(); }))))));
        }
        if let Some(m) = self.diff_confirm(p, cx) { modals.push(m); }
        if self.quit_confirm {
            let n = self.tabs.iter().filter(|t| matches!(&t.buf, Buf::Edit(e) if e.dirty())).count();
            modals.push(modal("quit-modal", 400., p, |c| c
                .child(div().text_sm().text_color(p.fg).child(format!("Save changes to {n} file{} before closing?", if n == 1 { "" } else { "s" })))
                .child(div().text_xs().text_color(p.fg_dim).child("Your changes will be lost if you do not save them."))
                .child(h_flex().gap_2().justify_end()
                    .child(small_btn("q-cancel", "Cancel", false, p).tooltip(crate::tip("Do not quit; go back to editing")).px_3().on_click(cx.listener(|this, _, _, cx| { this.quit_confirm = false; cx.notify(); })))
                    .child(small_btn("q-discard", "Don't save", false, p).tooltip(crate::tip("Quit now and lose all unsaved changes")).px_3().on_click(cx.listener(|this, _, _, cx| { this.quit_confirm = false; cx.quit(); })))
                    .child(small_btn("q-save", "Save all", true, p).tooltip(crate::tip("Save every file with unsaved changes, then quit (Enter)")).px_3().on_click(cx.listener(|this, _, _, cx| this.quit_save_all(cx)))))));
        }
        if let Some((id, close, name)) = self.conflict.and_then(|(id, c)| self.tab_ix(id).map(|i| (id, c, self.tabs[i].name.clone()))) {
            modals.push(modal("conflict-modal", 420., p, |c| c
                .child(div().text_sm().text_color(p.fg).child(format!("{name} was changed on disk by another program")))
                .child(div().text_xs().text_color(p.fg_dim).child("Overwrite it with your version, or reload the file from disk and lose your edits?"))
                .child(h_flex().gap_2().justify_end()
                    .child(small_btn("cx-cancel", "Cancel", false, p).tooltip(crate::tip("Do nothing; the file stays changed on disk and unsaved here")).px_3().on_click(cx.listener(|this, _, _, cx| { this.conflict = None; cx.notify(); })))
                    .child(small_btn("cx-reload", "Reload from disk", false, p).tooltip(crate::tip("Load the file from disk again and lose your unsaved edits")).px_3().on_click(cx.listener(move |this, _, _, cx| { this.conflict = None; if let Some(i) = this.tab_ix(id) { this.reload_tab(i, cx); if close { this.close_tab(i, cx); } } cx.notify(); })))
                    .child(small_btn("cx-over", "Overwrite", true, p).tooltip(crate::tip("Write your version over the file on disk, replacing the other program's changes")).px_3().on_click(cx.listener(move |this, _, _, cx| {
                        this.conflict = None;
                        if let Some(i) = this.tab_ix(id) { if this.try_save(i, true) == Ok(true) && close { this.close_tab(i, cx); } }
                        cx.notify();
                    }))))));
        }

        // ---- status bar ----
        let item = |id: ElementId, t: SharedString, s: String| div().id(id).px_2().h(px(20.)).flex().items_center().rounded(px(theme::CTRL)).when(!s.is_empty(), |d| d.tooltip(crate::tip(t.clone()))).child(s);
        let status = panel(p.side).h(px(STATUS_H)).flex_none().px_2().border_t_1().border_color(p.border).flex().items_center().justify_between().text_xs().text_color(p.status_fg)
            .child(h_flex().gap_1().child(item("sb-left".into(), "Status: the open file or folder path, or the last message".into(), status_left)).when(ro, |d| d.child(item("sb-ro".into(), "Files over 64 MB open read-only to keep Nib fast".into(), "Read-only (> 64 MB)".into()))).when(cli::share_running().is_some(), |d| d.child(item("sb-web".into(), "This folder is shared over the web; use File > Share over web to stop".into(), "Web: ON".into()))))
            .child(h_flex().gap_1()
                .children(status_right.into_iter().enumerate().map(|(ix, s)| { let t = status_tip(&s); item(("sb-r", ix).into(), t.into(), s) }))
                .children(lang_label.map(|l| {
                    let b = self.lang_b.clone();
                    let on = self.lang_menu.is_some();
                    let hover = if self.mode.is_dark() { hsla(0., 0., 1., 0.09) } else { hsla(0., 0., 0., 0.07) };
                    div().id("lang-btn").relative().px_2().h(px(20.)).flex().items_center().rounded(px(theme::CTRL)).cursor_pointer()
                        .when(on, |d| d.bg(hover)).hover(move |d| d.bg(hover))
                        .tooltip(|_, cx| cx.new(|_| Tip("Select language mode".into())).into())
                        .child(canvas(move |bd, _, _| b.set(bd), |_, _, _, _| {}).absolute().size_full())
                        .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| { this.lang_toggle(cx); cx.stop_propagation(); }))
                        .child(l)
                }))
                .child(item("sb-enc".into(), "File encoding".into(), enc.into())).child(item("sb-eol".into(), "Line endings: CRLF is Windows style, LF is Unix style".into(), eol.into()))
                .child(item("sb-theme".into(), "Current colour theme; change it with the sun/moon button or View > Theme".into(), if self.mode.is_dark() { "Dark Modern".into() } else { "Light Modern".into() })));

        let dlg = self.dialog_view(p, w.viewport_size().height.into(), cx);
        let colpop = self.col_menu.map(|at| self.col_popup(at, p, cx));
        let popup = self.menu.map(|i| self.menu_popup(i, p, cx));
        let tpop = self.tmenu.clone().map(|m| self.tree_menu_popup(&m, p, cx));
        let lpop = self.lang_popup(p, cx);
        let qpop = self.qs_popup(p, cx);
        let tabpop = self.tab_menu_popup(p, cx);
        let svpop = self.sv_menu_popup(p, cx);
        v_flex().size_full().relative().track_focus(&self.focus).on_key_down(cx.listener(|this, ev: &KeyDownEvent, w, cx| {
                // Printable keys arrive again as text through the input handler (ime.rs); take them there only.
                if Self::char_comes_as_text(ev) && this.focus.is_focused(w) { return; }
                this.key(ev, cx)
            }))
            .child({
                let (view, focus) = (cx.entity(), self.focus.clone());
                canvas(|_, _, _| {}, move |b, _, w, cx| w.handle_input(&focus, ElementInputHandler::new(b, view), cx)).absolute().size_0()
            })
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, w, cx| {
                let had_edit = this.tedit.is_some();
                this.ime_marked = 0;
                this.sv_blur();
                this.tedit_cancel();
                if this.menu.take().is_some() | this.col_menu.take().is_some() | this.tmenu.take().is_some() | this.lang_menu.take().is_some() | this.qs.take().is_some() | this.pui.menu.take().is_some() | had_edit { cx.notify(); }
                this.tree_focus = false;
                if this.gv.pick_focus { this.gv.pick_focus = false; cx.notify(); }
                if this.term_focus { this.term_focus = false; cx.notify(); }
                this.wv.focus_parent();
                w.focus(&this.focus, cx)
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, _, _, cx| { if this.tmenu.take().is_some() | this.lang_menu.take().is_some() | this.qs.take().is_some() | this.pui.menu.take().is_some() { cx.notify(); } }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, w, cx| {
                if this.sv_mouse(ev, cx) { return; }
                if ev.pressed_button != Some(MouseButton::Left) { this.dragging = false; this.drag_sidebar = false; this.term_drag = false; this.pui.drag = None; return; }
                if let Some(i) = this.pui.drag {
                    let b = this.pui.row.get();
                    this.panes.set_boundary(i, f32::from(ev.position.x - b.origin.x), f32::from(b.size.width));
                    cx.notify();
                    return;
                }
                if this.term_drag {
                    let vh = f32::from(w.viewport_size().height);
                    this.term_h = (vh - STATUS_H - f32::from(ev.position.y)).clamp(80.0, (vh * 0.8).max(120.0));
                    cx.notify();
                    return;
                }
                if this.drag_sidebar {
                    let max = (f32::from(w.viewport_size().width) * 0.7).max(200.0);
                    this.sidebar_w = f32::from(ev.position.x).clamp(180.0, max);
                    cx.notify();
                } else if this.dragging {
                    if let Some(pos) = this.pos_at(ev.position) { this.set_head(pos, true, false, cx); }
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| { this.dragging = false; this.drag_sidebar = false; this.term_drag = false; this.term_sel = false; this.pui.drag = None; this.sv_drag_end(); }))
            .bg(p.chrome).text_color(p.fg).font_family(theme::ui_font())
            .child(bar)
            .child(div().h(px(1.)).w_full().flex_none().bg(p.border))
            .child(v_flex().flex_1().min_h_0()
                .child(h_flex().relative().flex_1().min_h_0().child(sidebar).child(right).child(handle))
                .child(status))
            .children(popup)
            .children(colpop)
            .children(tpop)
            .children(lpop)
            .children(qpop)
            .children(tabpop)
            .children(svpop)
            .children(modals)
            .children(dlg)
    }
}

impl Nib {
    fn find_panel(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let f = &self.find;
        let o = f.opts;
        let count = if let Some(e) = &f.err { e.clone() }
            else if f.busy { "…".into() }
            else if f.q.text.is_empty() { String::new() }
            else if f.matches.is_empty() { "No results".into() }
            else { format!("{} of {}{}", f.cur.map(|c| c + 1).unwrap_or(0), f.matches.len(), if f.capped { "+" } else { "" }) };
        let err = f.err.is_some() || (!f.q.text.is_empty() && f.matches.is_empty() && !f.busy);
        let row1 = h_flex().gap_1().items_center()
            .child(small_btn("f-exp", if f.replace { "▾" } else { "▸" }, false, p).tooltip(crate::tip(if f.replace { "Hide the Replace row" } else { "Show the Replace row (Ctrl+H)" })).on_click(cx.listener(|this, _, _, cx| { this.find.replace = !this.find.replace; cx.notify(); })))
            .child(input_box(&f.q, self.find_active && f.focus == FF::Q, p, "Find").id("f-q").tooltip(crate::tip("Text to find in this file. Enter goes to the next match, Shift+Enter to the previous, Esc closes"))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| { this.find_active = true; this.find.focus = FF::Q; cx.stop_propagation(); cx.notify(); })))
            .child(small_btn("f-case", "Aa", o.case, p).tooltip(crate::tip("Match case (Alt+C)")).on_click(cx.listener(|this, _, _, cx| { this.find.opts.case ^= true; this.opts_changed(cx); })))
            .child(small_btn("f-word", "ab", o.word, p).tooltip(crate::tip("Match whole words only (Alt+W)")).on_click(cx.listener(|this, _, _, cx| { this.find.opts.word ^= true; this.opts_changed(cx); })))
            .child(small_btn("f-re", ".*", o.regex, p).tooltip(crate::tip("Use a regular expression (Alt+R)")).on_click(cx.listener(|this, _, _, cx| { this.find.opts.regex ^= true; this.opts_changed(cx); })))
            .child(div().w(px(92.)).flex_none().text_xs().text_color(if err { rgba(0xf48771ff).into() } else { p.fg_dim }).truncate().child(count))
            .child(small_btn("f-prev", "↑", false, p).tooltip(crate::tip("Previous match (Shift+Enter, Shift+F3)")).on_click(cx.listener(|this, _, _, cx| this.find_step(false, cx))))
            .child(small_btn("f-next", "↓", false, p).tooltip(crate::tip("Next match (Enter, F3)")).on_click(cx.listener(|this, _, _, cx| this.find_step(true, cx))))
            .child(small_btn("f-x", "×", false, p).tooltip(crate::tip("Close the find bar (Esc)")).on_click(cx.listener(|this, _, _, cx| { this.find_open = false; this.find_active = false; cx.notify(); })));
        let row2 = f.replace.then(|| h_flex().gap_1().items_center().child(div().w(px(24.)).flex_none())
            .child(input_box(&f.r, self.find_active && f.focus == FF::R, p, "Replace").id("f-r").tooltip(crate::tip("Replacement text. Enter replaces the current match, Ctrl+Enter replaces all"))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| { this.find_active = true; this.find.focus = FF::R; cx.stop_propagation(); cx.notify(); })))
            .child(small_btn("f-pc", "AB", o.preserve, p).tooltip(crate::tip("Preserve case: keep the capitalisation of each match when replacing (Alt+P)")).on_click(cx.listener(|this, _, _, cx| { this.find.opts.preserve ^= true; cx.notify(); })))
            .child(small_btn("f-rep", "Replace", false, p).tooltip(crate::tip("Replace the current match (Enter in the Replace box)")).px_2().on_click(cx.listener(|this, _, _, cx| this.replace_current(cx))))
            .child(small_btn("f-all", "All", false, p).tooltip(crate::tip("Replace all matches in this file (Ctrl+Enter in the Replace box)")).px_2().on_click(cx.listener(|this, _, _, cx| this.replace_all(cx)))));
        div().absolute().top(px(8.)).right(px(18.)).w(px(540.)).p_2().rounded(px(RADIUS)).bg(p.panel).border_1().border_color(p.border)
            .flex().flex_col().gap_1().child(row1).children(row2)
            .children(f.notice.clone().map(|n| div().pl(px(28.)).text_xs().text_color(p.fg_dim).child(n)))
    }

    fn folder_search_view(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let f = &self.find;
        let o = f.opts;
        let summary = if let Some(e) = &f.err { e.clone() }
            else if f.folder_busy { "Searching…".into() }
            else if f.folder_done { format!("{} results in {} file{}{}", f.hits.len(), f.hit_files, if f.hit_files == 1 { "" } else { "s" }, if f.hit_capped { " (limited)" } else { "" }) + &if f.skipped_files > 0 { format!("; {} non-UTF-8 file{} skipped", f.skipped_files, if f.skipped_files == 1 { "" } else { "s" }) } else { String::new() } }
            else if f.live { "Type to search. Binary files are skipped.".into() }
            else { "Type a query and press Enter. Binary files are skipped.".into() };
        // One virtualised list over the flattened rows (file headers + hits); every row is 24 px high.
        let list = uniform_list("hits", f.frows.len(), cx.processor(move |this: &mut Nib, range: std::ops::Range<usize>, _w, cx| {
            range.filter_map(|ix| {
                match *this.find.frows.get(ix)? {
                    search::FRow::File(gi) => {
                        let g = this.find.groups.get(gi)?;
                        let open = !this.find.collapsed.contains(&g.rel);
                        let (dir, fname) = match g.rel.rsplit_once(['/', '\\']) { Some((d, n)) => (d.to_string(), n.to_string()), None => (String::new(), g.rel.clone()) };
                        let tip = format!("{} - {} match{}; click to {} the matches of this file", g.rel, g.len, if g.len == 1 { "" } else { "es" }, if open { "fold" } else { "unfold" });
                        let gname = SharedString::from(format!("fgrp{gi}"));
                        let replacing = this.find.replace && this.find.hit_re.is_some() && this.hits_current();
                        Some(h_flex().id(("fhead", gi)).group(gname.clone()).w_full().h(px(24.)).px_1().gap_1().items_center().cursor_pointer().hover(|d| d.bg(p.hover)).tooltip(crate::tip(tip))
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_group(gi, cx)))
                            .child(chev(open, p.fg_dim))
                            .child(icon_img(fileicons::file_id(&fname)))
                            .child(div().flex_none().max_w(px(160.)).text_xs().text_color(p.fg).truncate().child(fname))
                            .child(div().flex_1().min_w_0().text_xs().text_color(p.fg_dim).truncate().child(dir))
                            .when(replacing, |d| d.child(h_flex().gap(px(2.)).flex_none().invisible().group_hover(gname, |d| d.visible())
                                .child(row_action(("fh-rep", gi), "icons/replace.svg", p).tooltip(crate::tip("Replace all matches in this file with the replacement text")).on_click(cx.listener(move |this, _, _, cx| { this.replace_hits(RScope::File(gi), cx); cx.stop_propagation(); })))
                                .child(row_action(("fh-dis", gi), "icons/close.svg", p).tooltip(crate::tip("Dismiss this file: hide its matches from the list without changing anything; the next search brings them back")).on_click(cx.listener(move |this, _, _, cx| { this.dismiss_hits(RScope::File(gi), cx); cx.stop_propagation(); })))))
                            .child(div().flex_none().px_1().rounded(px(8.)).bg(p.hover).text_xs().text_color(p.fg_dim).child(g.len.to_string())))
                    }
                    search::FRow::Hit(hi) => {
                        let h = this.find.hits.get(hi)?;
                        let range = search::hit_range(&h.text, h.tcol, h.mlen);
                        let preview = this.find.replace && this.find.hit_re.is_some();
                        let replacing = preview && this.hits_current();
                        let text = match (range, &this.find.hit_re) {
                            // Replacement preview: the match struck through in the error colour, the new text after it on the added colour.
                            (Some(r), Some(re)) if preview => {
                                let new = search::replacement(re, h.text[r.clone()].as_bytes(), &this.find.r.text, &this.find.hit_opts);
                                let shown = format!("{}{}{}{}", &h.text[..r.start], &h.text[r.clone()], new, &h.text[r.end..]);
                                let mut hs = vec![(r.clone(), HighlightStyle { color: Some(p.fg_dim), background_color: Some(p.error.opacity(0.18)), strikethrough: Some(StrikethroughStyle { thickness: px(1.), color: Some(p.error) }), ..Default::default() })];
                                if !new.is_empty() { hs.push((r.end..r.end + new.len(), HighlightStyle { color: Some(p.fg), background_color: Some(p.number.opacity(0.28)), ..Default::default() })); }
                                StyledText::new(shown).with_highlights(hs).into_any_element()
                            }
                            (Some(r), _) => StyledText::new(h.text.clone()).with_highlights(vec![(r, HighlightStyle { background_color: Some(p.accent.opacity(0.4)), color: Some(p.fg), ..Default::default() })]).into_any_element(),
                            _ => h.text.clone().into_any_element(),
                        };
                        let hname = SharedString::from(format!("fhit{hi}"));
                        Some(h_flex().id(("hit", hi)).group(hname.clone()).w_full().h(px(24.)).pl(px(26.)).pr_2().gap_2().items_center().cursor_pointer().hover(|d| d.bg(p.hover)).tooltip(crate::tip(format!("{}:{} - click to open the match", h.rel, h.line + 1)))
                            .on_click(cx.listener(move |this, _, _, cx| this.open_hit(hi, cx)))
                            .child(div().flex_none().min_w(px(28.)).text_xs().font_family(theme::mono_font()).text_color(p.fg_dim).child(format!("{}", h.line + 1)))
                            .child(div().flex_1().min_w_0().text_xs().font_family(theme::mono_font()).text_color(p.fg).truncate().child(text))
                            .when(replacing, |d| d.child(h_flex().gap(px(2.)).flex_none().invisible().group_hover(hname, |d| d.visible())
                                .child(row_action(("hit-rep", hi), "icons/replace.svg", p).tooltip(crate::tip("Replace this match with the replacement text")).on_click(cx.listener(move |this, _, _, cx| { this.replace_hits(RScope::One(hi), cx); cx.stop_propagation(); })))
                                .child(row_action(("hit-dis", hi), "icons/close.svg", p).tooltip(crate::tip("Dismiss this match: hide it from the list without changing anything; the next search brings it back")).on_click(cx.listener(move |this, _, _, cx| { this.dismiss_hits(RScope::One(hi), cx); cx.stop_propagation(); }))))))
                    }
                }
            }).collect::<Vec<_>>()
        })).size_full().track_scroll(&self.hits_scroll);
        let verr = f.show_filters.then(|| self.filters().validate()).flatten();
        let filt = f.show_filters.then(|| {
            let lbl = |t: &'static str| div().text_xs().text_color(p.fg_dim).child(t);
            let inp = |id: &'static str, b: &LineInput, ff: FF, ph: &'static str, tp: &'static str| input_box(b, self.find_active && f.focus == ff, p, ph).flex_none().w_full().id(id).tooltip(crate::tip(tp))
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| { this.find_active = true; this.find.focus = ff; cx.stop_propagation(); cx.notify(); }));
            v_flex().gap_1()
                .child(lbl("files to include")).child(inp("fs-inc", &f.inc, FF::Inc, "e.g. *.ts, src/**", "Only search files matching these glob patterns, comma-separated: *.ts, src/**"))
                .child(lbl("files to exclude")).child(inp("fs-exc", &f.exc, FF::Exc, "e.g. *.log, dist", "Skip files matching these glob patterns, comma-separated: *.log, dist"))
                .child(h_flex().id("fs-ign").gap_2().items_center().h(px(22.)).cursor_pointer().tooltip(crate::tip("When on, skip files matched by .gitignore and the exclude settings; the choice is saved"))
                    .on_click(cx.listener(|this, _, _, cx| { this.find.use_ignore ^= true; this.save_settings(); this.folder_live_changed(cx); cx.notify(); }))
                    .child(div().w(px(14.)).h(px(14.)).flex_none().flex().items_center().justify_center().rounded(px(3.)).border_1()
                        .border_color(if f.use_ignore { p.accent } else { p.fg_dim }).bg(if f.use_ignore { p.accent } else { gpui_kit::transparent_black() })
                        .text_color(rgb(0xffffff)).text_xs().child(if f.use_ignore { "✓" } else { "" }))
                    .child(div().text_xs().text_color(p.fg).child("Use exclude settings and ignore files")))
                .children(verr.clone().map(|e| div().text_xs().text_color(p.error).child(e)))
        });
        v_flex().size_full().px_2().gap_2()
            .child(h_flex().gap_1().items_center()
                .child(input_box(&f.q, self.find_active && f.focus == FF::Q, p, "Search in folder").id("fs-q").tooltip(crate::tip(if f.live { "Text to search for in every file of the open folder. Results appear while you type; Enter searches at once" } else { "Text to search for in every file of the open folder. Press Enter to run the search" }))
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| { this.find_active = true; this.find.focus = FF::Q; cx.stop_propagation(); cx.notify(); })))
                .child(small_btn("fs-case", "Aa", o.case, p).tooltip(crate::tip("Match case (Alt+C)")).on_click(cx.listener(|this, _, _, cx| { this.find.opts.case ^= true; this.opts_changed(cx); })))
                .child(small_btn("fs-word", "ab", o.word, p).tooltip(crate::tip("Match whole words only (Alt+W)")).on_click(cx.listener(|this, _, _, cx| { this.find.opts.word ^= true; this.opts_changed(cx); })))
                .child(small_btn("fs-re", ".*", o.regex, p).tooltip(crate::tip("Use a regular expression (Alt+R)")).on_click(cx.listener(|this, _, _, cx| { this.find.opts.regex ^= true; this.opts_changed(cx); })))
                .child(small_btn("fs-live", "Live", f.live, p).tooltip(crate::tip(if f.live { "Search as you type (runs 300 ms after the last keystroke). Click to search only when you press Enter; the choice is saved" } else { "Search only when you press Enter. Click to search as you type; the choice is saved" }))
                    .on_click(cx.listener(|this, _, _, cx| { let on = !this.find.live; this.set_live(on, cx); }))))
            .child(h_flex().justify_between().h(px(18.)).flex_none()
                .child(small_btn("fs-exp", if f.replace { "▾ Replace" } else { "▸ Replace" }, f.replace, p).h(px(18.)).px_2().tooltip(crate::tip(if f.replace { "Hide the Replace box and the replacement previews" } else { "Show the Replace box: preview a replacement for every match, then replace one match, one file or all" }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.find.replace ^= true;
                        if !this.find.replace && this.find.focus == FF::R { this.find.focus = FF::Q; }
                        cx.notify();
                    })))
                .child(small_btn("fs-more", "…", f.show_filters, p).tooltip(crate::tip(if f.show_filters { "Hide the include/exclude filters" } else { "Show filters: which files to include or exclude" })).h(px(18.)).on_click(cx.listener(|this, _, _, cx| {
                    this.find.show_filters ^= true;
                    if !this.find.show_filters && matches!(this.find.focus, FF::Inc | FF::Exc) { this.find.focus = FF::Q; }
                    cx.notify();
                }))))
            .children(filt)
            .children(f.replace.then(|| v_flex().gap_1()
                .child(h_flex().gap_1().items_center()
                    .child(input_box(&f.r, self.find_active && f.focus == FF::R, p, "Replace").id("fs-r").tooltip(crate::tip("Replacement text. Matches in the list show a preview: the old text struck through, the new text after it. $1 works with regular expressions"))
                        .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| { this.find_active = true; this.find.focus = FF::R; cx.stop_propagation(); cx.notify(); })))
                    .child(small_btn("fs-pc", "AB", o.preserve, p).tooltip(crate::tip("Preserve case: keep the capitalisation of each match when replacing (Alt+P)")).on_click(cx.listener(|this, _, _, cx| { this.find.opts.preserve ^= true; this.find.hit_opts.preserve = this.find.opts.preserve; cx.notify(); }))))
                .child(h_flex().justify_end()
                    .children(self.hits_current().then(|| small_btn("fs-all", "Replace all", false, p).px_2().tooltip(crate::tip("Replace every match in the list; asks to confirm first")).on_click(cx.listener(|this, _, _, cx| this.ask_replace_all(cx))))))))
            .child(div().text_xs().text_color(p.fg_dim).child(summary))
            .children(f.rep_notice.clone().map(|n| div().text_xs().text_color(p.fg).child(n)))
            .child(div().relative().flex_1().min_h_0().child(list).child(Scrollbar::vertical(&self.hits_scroll)))
    }
}

/// Linux only, testhooks builds: NIB_DECORATIONS=client forces the in-window title bar buttons (a compositor that grants
/// server-side decorations, or a plain X11 WM, would otherwise draw its own). Normal builds leave the choice to the platform.
fn forced_decorations() -> Option<WindowDecorations> {
    #[cfg(all(feature = "testhooks", target_os = "linux"))]
    if std::env::var("NIB_DECORATIONS").as_deref() == Ok("client") { return Some(WindowDecorations::Client); }
    None
}

fn main() {
    let a: Vec<String> = args_lossy();
    if cli::is_cli_args(&a) { std::process::exit(cli::run(&a)); }
    if sys::cli(&a) { return; }
    #[cfg(feature = "testhooks")]
    if a.get(1).map(|s| s.as_str()) == Some("--selftest-git") {
        sys::attach_console();
        let Some(repo) = a.get(2) else { eprintln!("usage: {} --selftest-git <repo>", branding::BIN_NAME); std::process::exit(2) };
        match patch::selftest(std::path::Path::new(repo)) {
            Ok(l) => { for x in l { println!("{x}") } println!("SELFTEST OK"); }
            Err(e) => { println!("SELFTEST FAILED: {e}"); std::process::exit(1) }
        }
        return;
    }
    #[cfg(feature = "testhooks")]
    if let Some(dir) = std::env::var_os("NIB_TEST_IDENT_DIR").filter(|d| std::path::Path::new(d).is_dir()) {
        // Test-only: record how the process was started (shell-extension tests set NIB_TEST_IDENT_DIR).
        let f = std::path::Path::new(&dir).join(format!("ident-{}.txt", std::process::id()));
        let _ = std::fs::write(f, format!("pid={}\nidentity={}\ncwd={}\nargs={:?}\n", std::process::id(), sys::pkg_identity().unwrap_or_else(|| "none".into()), std::env::current_dir().unwrap_or_default().display(), &a[1..]));
    }
    // Several paths (Explorer multi-select): the first folder is the root, files open as tabs; with no folder the first
    // file decides the root. Extra folders are ignored.
    let paths: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).filter(|p| !p.to_string_lossy().starts_with("--")).collect();
    let first_dir = paths.iter().position(|p| p.is_dir());
    let mut extras: Vec<PathBuf> = vec![];
    let target = match first_dir {
        Some(i) => {
            let p = paths[i].clone();
            extras = paths.iter().filter(|q| !q.is_dir()).cloned().collect();
            Target::Folder(clean(p.canonicalize().unwrap_or(p)))
        }
        None => match paths.first() {
            Some(p) => { extras = paths[1..].to_vec(); Target::File(p.clone()) }
            None => Target::None,
        },
    };
    extras.truncate(32);
    let title = match &target {
        Target::File(p) | Target::Folder(p) => format!("{} - {}", name_of(p), branding::APP_NAME),
        Target::None => branding::APP_NAME.into(),
    };
    let st = sys::Settings::load();
    let forced = if a.iter().any(|a| a == "--light") { Some(false) } else if a.iter().any(|a| a == "--dark") { Some(true) } else { st.dark };
    let mica = theme::detect_mica();
    let app = gpui_kit::application().with_assets(NibAssets);
    // macOS: closing the last window goes through on_window_should_close and asks about unsaved tabs; Explicit (the macOS
    // default) would also leave a window-less app in the Dock. Quit from the Dock / app menu / logout is vetoed by the
    // vendored gpui-pre-macos (`on_should_terminate`, registered below) and runs the same prompt.
    #[cfg(target_os = "macos")]
    let app = app.with_quit_mode(QuitMode::LastWindowClosed);
    // macOS Open With / Finder double-click / drop on the Dock icon arrive as file:// URLs (Info.plist declares the types).
    #[cfg(target_os = "macos")]
    let url_rx = {
        let (tx, rx) = async_channel::unbounded::<Vec<String>>();
        app.on_open_urls(move |urls| { let _ = tx.send_blocking(urls); });
        rx
    };
    app.run(move |cx| {
        gpui_kit::init(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(st.w), px(st.h)), cx)),
            window_background: if mica { WindowBackgroundAppearance::MicaBackdrop } else { WindowBackgroundAppearance::Opaque },
            window_min_size: Some(size(px(480.), px(320.))),
            window_decorations: forced_decorations(),
            ..gpui_kit::component::TitleBar::window_options()
        };
        #[allow(unused_variables)]
        let (main_win, main_view) = gpui_kit::open_window(options, cx, move |window, cx| {
            window.set_window_title(&title);
            let mode = if forced.unwrap_or_else(|| Nib::system_dark(window)) { ThemeMode::Dark } else { ThemeMode::Light };
            theme::apply(mode, Some(window), cx);
            let view = cx.new(|cx| Nib::new(target.clone(), extras.clone(), mode, cx));
            view.update(cx, |_, cx| {
                cx.observe_window_activation(window, |this, w, cx| { if w.is_window_active() { this.check_external(cx); this.refresh_git(cx); } }).detach();
            });
            view.update(cx, |t, _| t.pref = forced);
            let v3 = view.clone();
            window.observe_window_appearance(move |w, cx| {
                v3.update(cx, |t, cx| {
                    if t.pref.is_none() {
                        t.mode = if Nib::system_dark(w) { ThemeMode::Dark } else { ThemeMode::Light };
                        theme::apply(t.mode, Some(w), cx);
                        t.refresh_diff_syntax(cx);
                        cx.notify();
                    }
                });
            }).detach();
            let v2 = view.clone();
            window.on_window_should_close(cx, move |_w, cx| v2.update(cx, |this, cx| this.should_close(cx)));
            cx.on_app_quit(|_| async { cli::share_on_exit(); }).detach();
            let fh = view.read(cx).focus.clone();
            window.focus(&fh, cx);
            view
        }).expect("window");
        #[cfg(target_os = "macos")]
        {
            // Dock / app-menu / logout Quit: the platform cancels it and calls this; ask about unsaved tabs, then quit for real.
            {
                let weak = main_view.downgrade();
                let mut acx = cx.to_async();
                gpui_macos::on_should_terminate(Box::new(move || {
                    if weak.update(&mut acx, |this, cx| { cx.activate(true); this.request_quit(cx); }).is_err() {
                        // The main view is gone: nothing left to ask about.
                        let _ = acx.update(|cx| cx.quit());
                        return;
                    }
                    let _ = main_win.update(&mut acx, |_, window, _| window.activate_window());
                }));
            }
            let weak = main_view.downgrade();
            cx.spawn(async move |cx| {
                while let Ok(urls) = url_rx.recv().await {
                    let _ = weak.update(cx, |this, cx| {
                        for p in urls.iter().filter_map(|u| sys::file_url_path(u)) {
                            if p.is_dir() { this.open_folder(p, cx); } else if p.is_file() { this.open_file(p, cx); }
                        }
                        cx.activate(true);
                    });
                }
            }).detach();
        }
        cx.activate(true);
    });
}
