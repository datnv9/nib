//! Quick switcher (tab-strip list button and Ctrl+P): searchable list of the open tabs, plus project files
//! (when a folder is open and the filter is not empty). Enter / click jumps.
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::component::h_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::buf::Buf;
use crate::input::LineInput;
use crate::theme::{self, Palette, RADIUS};
use crate::{fileicons, icon_img, name_of, Nib};

/// Most project files appended below the open tabs.
const MAX_FILES: usize = 50;
/// The background walk stops here (huge trees stay responsive).
const WALK_CAP: usize = 40_000;

pub(crate) struct Qs {
    pub inp: LineInput,
    pub sel: usize,
    /// Project files (path, lower-case relative path with `/`); None while the background walk runs.
    pub files: Option<Arc<Vec<(PathBuf, String)>>>,
    pub scroll: ScrollHandle,
}

#[derive(Clone, PartialEq, Debug)]
pub(crate) enum QItem { Tab(usize), File(PathBuf) }

/// Lower is better; None = no match. Name beats path; substring beats subsequence.
pub(crate) fn score(q: &str, name: &str, rel: &str) -> Option<u32> {
    if q.is_empty() { return Some(0); }
    score_lc(q, &name.to_lowercase(), &rel.to_lowercase())
}

/// `score` for an already lower-case query, name and relative path.
fn score_lc(q: &str, n: &str, r: &str) -> Option<u32> {
    if q.is_empty() { return Some(0); }
    if n.starts_with(q) { return Some(0); }
    if n.contains(q) { return Some(1); }
    if r.contains(q) { return Some(2); }
    if subseq(q, n) { return Some(3); }
    None
}

fn subseq(q: &str, h: &str) -> bool {
    let mut it = h.chars();
    q.chars().all(|c| it.any(|x| x == c))
}

fn rel_of(root: Option<&PathBuf>, p: &Path) -> String {
    let r = root.and_then(|r| p.strip_prefix(r).ok()).unwrap_or(p);
    r.to_string_lossy().replace('\\', "/")
}

fn dir_of(rel: &str) -> String { rel.rsplit_once('/').map(|x| x.0.to_string()).unwrap_or_default() }

impl Nib {
    pub(crate) fn qs_toggle(&mut self, cx: &mut Context<Self>) {
        if self.qs.is_some() { self.qs = None; cx.notify(); return; }
        self.tmenu = None; self.menu = None; self.col_menu = None; self.lang_menu = None; self.pui.menu = None; self.tedit_cancel();
        self.qs = Some(Qs { inp: LineInput::default(), sel: 0, files: None, scroll: ScrollHandle::new() });
        if let Some(root) = self.root.clone() {
            cx.spawn(async move |this, cx| {
                let v = cx.background_spawn(async move {
                    let mut out: Vec<(PathBuf, String)> = vec![];
                    for e in ignore::WalkBuilder::new(&root).follow_links(false).build().flatten() {
                        if !e.file_type().is_some_and(|t| t.is_file()) { continue; }
                        let p = e.into_path();
                        let rel = rel_of(Some(&root), &p).to_lowercase();
                        out.push((p, rel));
                        if out.len() >= WALK_CAP { break; }
                    }
                    out
                }).await;
                this.update(cx, |t, cx| { if let Some(q) = t.qs.as_mut() { q.files = Some(Arc::new(v)); cx.notify(); } }).ok();
            }).detach();
        } else if let Some(q) = self.qs.as_mut() { q.files = Some(Arc::new(vec![])); }
        cx.notify();
    }

    /// Filtered rows: matching open tabs (best first, then strip order), then matching project files.
    pub(crate) fn qs_items(&self) -> Vec<QItem> {
        let Some(qs) = self.qs.as_ref() else { return vec![] };
        let q = qs.inp.text.trim().to_lowercase();
        let mut tabs: Vec<(u32, usize)> = self.tabs.iter().enumerate().filter_map(|(i, t)| score(&q, &t.name, &rel_of(self.root.as_ref(), &t.path)).map(|s| (s, i))).collect();
        tabs.sort_by_key(|x| x.0);
        let mut out: Vec<QItem> = tabs.into_iter().map(|x| QItem::Tab(x.1)).collect();
        if !q.is_empty() {
            if let Some(files) = qs.files.as_ref() {
                let open: HashSet<&Path> = self.tabs.iter().map(|t| t.path.as_path()).collect();
                // (score, rel len, walk index): the index keeps ties in walk order, as a stable sort would.
                let mut hits: Vec<(u32, usize, usize, &PathBuf)> = files.iter().enumerate()
                    .filter(|(_, (p, _))| !open.contains(p.as_path()))
                    .filter_map(|(i, (p, rel))| {
                        let name = rel.rsplit('/').next().unwrap_or(rel);
                        score_lc(&q, name, rel).map(|s| (s, rel.len(), i, p))
                    }).collect();
                if hits.len() > MAX_FILES {
                    hits.select_nth_unstable_by_key(MAX_FILES - 1, |x| (x.0, x.1, x.2));
                    hits.truncate(MAX_FILES);
                }
                hits.sort_by_key(|x| (x.0, x.1, x.2));
                out.extend(hits.into_iter().map(|x| QItem::File(x.3.clone())));
            }
        }
        out
    }

    fn qs_pick(&mut self, it: QItem, cx: &mut Context<Self>) {
        self.qs = None;
        match it {
            QItem::Tab(i) => self.activate(i, cx),
            QItem::File(p) => self.open_file(p, cx),
        }
        cx.notify();
    }

    pub(crate) fn qs_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let items = self.qs_items();
        let n = items.len();
        match k.key.as_str() {
            "escape" => self.qs = None,
            "p" if k.modifiers.control && !k.modifiers.alt => self.qs = None,
            "enter" => {
                let it = self.qs.as_ref().and_then(|q| items.get(q.sel.min(n.saturating_sub(1))).cloned());
                if let Some(it) = it { self.qs_pick(it, cx); }
            }
            "down" | "up" => if let Some(q) = self.qs.as_mut() {
                q.sel = if n == 0 { 0 } else if k.key == "down" { (q.sel + 1) % n } else { (q.sel + n - 1) % n };
                q.scroll.scroll_to_item(q.sel);
            },
            key => {
                let ctrl = k.modifiers.control && !k.modifiers.alt;
                let clip = if ctrl && key == "v" { cx.read_from_clipboard().and_then(|c| c.text()) } else { None };
                if let Some(q) = self.qs.as_mut() {
                    if q.inp.key(key, k.key_char.as_deref(), ctrl, clip) == Some(true) { q.sel = 0; q.scroll.scroll_to_item(0); }
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn qs_popup(&self, p: Palette, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let qs = self.qs.as_ref()?;
        let bg: Hsla = if self.mode.is_dark() { hsla(0., 0., 0.17, 1.) } else { hsla(0., 0., 0.98, 1.) };
        let w = 480.0f32.min((self.vp_w - 16.0).max(240.0));
        let left = ((self.vp_w - w) / 2.0).max(8.0);
        let items = self.qs_items();
        let sel = qs.sel.min(items.len().saturating_sub(1));
        let n_tabs = items.iter().filter(|i| matches!(i, QItem::Tab(_))).count();
        let loading = qs.files.is_none() && !qs.inp.text.trim().is_empty();
        let row_h = 30.0f32;
        let list = div().id("qs-list").flex().flex_col().max_h(px(row_h * 10.0)).overflow_y_scroll().track_scroll(&qs.scroll)
            .children(items.iter().cloned().enumerate().map(|(i, it)| {
                let (name, path, dirty, on_tab) = match &it {
                    QItem::Tab(ti) => {
                        let t = &self.tabs[*ti];
                        (t.name.to_string(), &t.path, matches!(&t.buf, Buf::Edit(e) if e.dirty()), *ti == self.active)
                    }
                    QItem::File(path) => (name_of(path), path, false, false),
                };
                let dir = dir_of(&rel_of(self.root.as_ref(), path));
                let ic = fileicons::file_id(&name_of(path));
                let it2 = it.clone();
                h_flex().id(("qs", i)).h(px(row_h)).flex_none().px_2().gap_2().items_center().rounded(px(theme::CTRL)).cursor_pointer()
                    .when(i == sel, |d| d.bg(p.selection.opacity(0.6))).when(i != sel, |d| d.hover(|d| d.bg(p.hover)))
                    .tooltip(crate::tip(if on_tab { format!("{} - already open; click to switch to it", path.display()) } else if matches!(it, QItem::Tab(_)) { format!("{} - open tab; click to switch to it", path.display()) } else { format!("{} - click to open it", path.display()) })).on_click(cx.listener(move |this, _, _, cx| this.qs_pick(it2.clone(), cx)))
                    .child(icon_img(ic).w(px(14.)).h(px(14.)))
                    .child(div().flex_none().max_w(px(260.)).truncate().text_color(p.fg).child(name))
                    .child(div().flex_1().min_w_0().truncate().text_xs().text_color(p.fg_dim).child(dir))
                    .when(dirty, |d| d.child(div().id(("qsd", i)).tooltip(crate::tip("This tab has unsaved changes")).flex_none().text_color(p.fg).child("●")))
                    .when(on_tab && !dirty, |d| d.child(div().id(("qso", i)).tooltip(crate::tip("This is the tab you are looking at now")).flex_none().text_xs().text_color(p.fg_dim).child("open")))
            }));
        let hint = if items.is_empty() { if loading { "Indexing project files…" } else { "No matches" } } else if qs.inp.text.trim().is_empty() || n_tabs == items.len() { "" } else { "Project files below open tabs" };
        Some(div().id("qs").absolute().top(px(40.)).left(px(left)).occlude().w(px(w)).p_1().gap_1().rounded(px(RADIUS)).bg(bg).shadow_lg()
            .border_1().border_color(p.border).text_sm().text_color(p.fg).flex().flex_col()
            .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.stop_propagation()))
            .child(crate::input_box(&qs.inp, true, p, if self.root.is_some() { "Go to open tab or file…" } else { "Go to open tab…" }))
            .child(list)
            .when(!hint.is_empty(), |d| d.child(div().px_2().h(px(20.)).text_xs().text_color(p.fg_dim).child(hint)))
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{dir_of, score};
    #[test]
    fn scoring_order() {
        assert_eq!(score("", "a.rs", "src/a.rs"), Some(0));
        assert_eq!(score("ma", "main.rs", "src/main.rs"), Some(0));
        assert_eq!(score("ain", "main.rs", "src/main.rs"), Some(1));
        assert_eq!(score("src", "main.rs", "src/main.rs"), Some(2));
        assert_eq!(score("mrs", "main.rs", "src/main.rs"), Some(3));
        assert_eq!(score("srm", "main.rs", "src/main.rs"), None);
        assert_eq!(score("zzz", "main.rs", "src/main.rs"), None);
        assert_eq!(dir_of("a/b/c.rs"), "a/b");
        assert_eq!(dir_of("c.rs"), "");
    }
}
