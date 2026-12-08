//! Editor panes (VS Code "editor groups", horizontal only, 1..=3).
//!
//! `Panes` is pure bookkeeping on tab ids (which tab lives in which pane, each pane's active tab, the focused pane, widths).
//! `impl Nib` below is the glue: splitting, open-to-the-side, read-only mirror views of a file shown twice, rendering.
//!
//! Layout decision: ONE tab strip stays in the title bar and lists the tabs of the FOCUSED pane. With more than one pane every
//! pane also gets a thin header (active file name, close/join button) and a 2 px accent line on top when focused.
//! The same file in two panes: the second view is a read-only mirror (shares the rope / mmap of the editable tab, follows it live).
use std::{cell::Cell, path::PathBuf, rc::Rc};

use gpui_kit::component::{h_flex, scroll::Scrollbar, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use std::sync::Arc;

use crate::buf::{self, disp_col, disp_width, Buf, Sel, Pos};
use crate::theme::{self, Palette, RADIUS};
use crate::{blame, branding, compare, fsys, gutter_w, name_of, styled_line, views, Nib, Tab, Target, FONT_PX, LINE_H, PAD};

pub const MAX_PANES: usize = 3;
pub const MIN_W: f32 = 200.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Group { pub ids: Vec<u64>, pub active: Option<u64>, pub w: f32 }

impl Group { fn new() -> Group { Group { ids: vec![], active: None, w: 1.0 } } }

#[derive(Clone, Debug, PartialEq)]
pub struct Panes { pub groups: Vec<Group>, pub focus: usize }

impl Default for Panes { fn default() -> Self { Panes { groups: vec![Group::new()], focus: 0 } } }

impl Panes {
    pub fn len(&self) -> usize { self.groups.len() }
    pub fn group_of(&self, id: u64) -> Option<usize> { self.groups.iter().position(|g| g.ids.contains(&id)) }
    pub fn active_id(&self) -> Option<u64> { self.groups.get(self.focus).and_then(|g| g.active) }
    pub fn ids(&self, g: usize) -> &[u64] { self.groups.get(g).map(|g| &g.ids[..]).unwrap_or(&[]) }

    fn equalize(&mut self) { let n = self.groups.len() as f32; for g in &mut self.groups { g.w = 1.0 / n; } }
    fn normalise(&mut self) { let s: f32 = self.groups.iter().map(|g| g.w).sum(); if s > 0.0 { for g in &mut self.groups { g.w /= s; } } else { self.equalize(); } }

    /// New tab (or re-add) into the focused pane and make it active there.
    pub fn add(&mut self, id: u64) { let g = self.focus; self.add_to(g, id); }

    /// Put `id` into pane `g` (removing it from wherever it was), make it active and focus the pane.
    pub fn add_to(&mut self, g: usize, id: u64) {
        if self.group_of(id).is_some() { self.remove(id); }
        let g = g.min(self.groups.len() - 1);
        self.groups[g].ids.push(id);
        self.groups[g].active = Some(id);
        self.focus = g;
    }

    /// Show `id` in its pane and focus that pane.
    pub fn activate(&mut self, id: u64) -> bool {
        let Some(g) = self.group_of(id) else { return false };
        self.groups[g].active = Some(id);
        self.focus = g;
        true
    }

    pub fn focus_group(&mut self, g: usize) -> bool { if g < self.groups.len() { self.focus = g; true } else { false } }

    /// Focus the next (d > 0) / previous pane, wrapping.
    pub fn focus_step(&mut self, d: isize) {
        let n = self.groups.len() as isize;
        self.focus = (self.focus as isize + d).rem_euclid(n) as usize;
    }

    /// Remove tab `id`. The pane picks its left neighbour (else right) as the new active tab; an emptied pane disappears
    /// (unless it is the only one).
    pub fn remove(&mut self, id: u64) {
        let Some(g) = self.group_of(id) else { return };
        let grp = &mut self.groups[g];
        let pos = grp.ids.iter().position(|x| *x == id).unwrap();
        grp.ids.remove(pos);
        if grp.active == Some(id) { grp.active = grp.ids.get(pos.saturating_sub(1)).copied(); }
        if self.groups[g].ids.is_empty() { self.drop_group(g); }
    }

    fn drop_group(&mut self, g: usize) {
        if self.groups.len() <= 1 { return; }
        self.groups.remove(g);
        if self.focus > g || self.focus >= self.groups.len() { self.focus = self.focus.saturating_sub(1).min(self.groups.len() - 1); }
        self.normalise();
    }

    /// Drop every empty pane (keeps at least one).
    pub fn prune_empty(&mut self) {
        let mut g = 0;
        while g < self.groups.len() && self.groups.len() > 1 {
            if self.groups[g].ids.is_empty() { self.drop_group(g); } else { g += 1; }
        }
    }

    /// Pane to use for "to the side" of `g`: the right neighbour, a new pane to its right (below `MAX_PANES`), else the left neighbour.
    /// May append an empty pane: callers fill it or call `prune_empty`.
    pub fn split_target(&mut self, g: usize) -> usize {
        let g = g.min(self.groups.len() - 1);
        if g + 1 < self.groups.len() { return g + 1; }
        if self.groups.len() < MAX_PANES {
            self.groups.insert(g + 1, Group::new());
            self.equalize();
            return g + 1;
        }
        g.saturating_sub(1)
    }

    /// Move tab `id` to pane `to`, active and focused. Returns the pane index it ended up in (the source pane may vanish).
    pub fn move_tab(&mut self, id: u64, to: usize) -> Option<usize> {
        let from = self.group_of(id)?;
        if to >= self.groups.len() || from == to { return None; }
        let grp = &mut self.groups[from];
        let pos = grp.ids.iter().position(|x| *x == id).unwrap();
        grp.ids.remove(pos);
        if grp.active == Some(id) { grp.active = grp.ids.get(pos.saturating_sub(1)).copied(); }
        self.groups[to].ids.push(id);
        self.groups[to].active = Some(id);
        let emptied = self.groups[from].ids.is_empty();
        self.focus = to;
        if emptied && self.groups.len() > 1 {
            self.groups.remove(from);
            if to > from { self.focus = to - 1; }
            self.normalise();
        }
        Some(self.focus)
    }

    /// Join pane `g` into its neighbour (left, else right); its tabs append there, the pane disappears. Returns the focused pane.
    pub fn join(&mut self, g: usize) -> Option<usize> {
        if self.groups.len() <= 1 || g >= self.groups.len() { return None; }
        let dst = if g > 0 { g - 1 } else { 1 };
        let moved = std::mem::take(&mut self.groups[g].ids);
        let act = self.groups[g].active;
        self.groups[dst].ids.extend(moved);
        if act.is_some() { self.groups[dst].active = act; }
        self.groups.remove(g);
        self.focus = if dst > g { dst - 1 } else { dst };
        self.normalise();
        Some(self.focus)
    }

    /// Pixel widths for `total` px (weights, each at least `MIN_W` unless the area is too small).
    pub fn widths(&self, total: f32) -> Vec<f32> { self.groups.iter().map(|g| g.w * total).collect() }

    /// Drag divider `i` (between pane i and i+1) to `x` px from the left edge of the pane area of width `total`.
    pub fn set_boundary(&mut self, i: usize, x: f32, total: f32) {
        if i + 1 >= self.groups.len() || total <= 0.0 { return; }
        let left: f32 = self.groups[..i].iter().map(|g| g.w).sum::<f32>() * total;
        let right: f32 = self.groups[..i + 2].iter().map(|g| g.w).sum::<f32>() * total;
        if right - left < 2.0 * MIN_W { return; }
        let x = x.clamp(left + MIN_W, right - MIN_W);
        self.groups[i].w = (x - left) / total;
        self.groups[i + 1].w = (right - x) / total;
    }
}

/// Per-frame UI state of the panes.
pub struct PaneUi {
    /// Text area bounds of each pane (hit-testing); index = pane.
    pub tb: [Rc<Cell<Bounds<Pixels>>>; MAX_PANES],
    /// Bounds of the whole pane row (divider drag).
    pub row: Rc<Cell<Bounds<Pixels>>>,
    pub drag: Option<usize>,
    /// Tab right-click menu: tab id and position.
    pub menu: Option<(u64, Point<Pixels>)>,
    /// Ctrl+K pressed (chord for Ctrl+Left / Ctrl+Right).
    pub chord: bool,
}

impl Default for PaneUi {
    fn default() -> Self {
        PaneUi { tb: Default::default(), row: Default::default(), drag: None, menu: None, chord: false }
    }
}

/// Status bar content produced by the focused pane.
pub struct StatusInfo { pub left: String, pub right: Vec<String>, pub lang: Option<String> }
impl Default for StatusInfo { fn default() -> Self { StatusInfo { left: "Ready".into(), right: vec![], lang: None } } }

#[derive(Clone, Copy, PartialEq)]
pub enum TMAct { Split, MoveSide, Close }

impl Nib {
    /// Text area bounds of the focused pane.
    pub(crate) fn tb(&self) -> Bounds<Pixels> { self.pui.tb[self.panes.focus.min(MAX_PANES - 1)].get() }

    /// `active` (index into `tabs`) follows the focused pane.
    pub(crate) fn sync_active(&mut self) {
        self.active = self.panes.active_id().and_then(|id| self.tab_ix(id)).unwrap_or(0);
    }

    /// Show tab `i` (focus its pane) without the activation side effects.
    pub(crate) fn show_tab(&mut self, i: usize) {
        if let Some(id) = self.tab_id(i) { if !self.panes.activate(id) { self.panes.add(id); } }
        self.active = i;
    }

    /// Indices of the focused pane's tabs, in strip order.
    pub(crate) fn focus_tab_ixs(&self) -> Vec<usize> {
        self.panes.ids(self.panes.focus).iter().filter_map(|id| self.tab_ix(*id)).collect()
    }

    pub(crate) fn focus_pane(&mut self, pi: usize, cx: &mut Context<Self>) {
        if pi == self.panes.focus || pi >= self.panes.len() { return; }
        self.panes.focus_group(pi);
        match self.panes.active_id().and_then(|id| self.tab_ix(id)) {
            Some(i) => self.activate(i, cx),
            None => { self.sync_active(); cx.notify(); }
        }
    }

    pub(crate) fn focus_step(&mut self, d: isize, cx: &mut Context<Self>) {
        let t = (self.panes.focus as isize + d).rem_euclid(self.panes.len() as isize) as usize;
        self.focus_pane(t, cx);
    }

    /// Read-only second view of text tab `i` (shares its content, follows it).
    fn make_mirror(&mut self, i: usize) -> Tab {
        let id = { self.tab_seq += 1; self.tab_seq };
        let s = &self.tabs[i];
        let buf = match &s.buf { Buf::Map(d) => Buf::Map(d.clone()), Buf::Edit(e) => Buf::Edit(e.mirror()), Buf::Err(m) => Buf::Err(m.clone()) };
        let path = s.path.clone();
        Tab {
            id, name: format!("{} (view)", s.name), buf, scroll: UniformListScrollHandle::new(), hscroll: 0.0, max_w: Rc::new(Cell::new(0.0)),
            sel: Sel::default(), goal: None, hint: None, hl: Rc::new(std::cell::RefCell::new(crate::hl::Hl::new(&path))), diff: None, blame: Default::default(),
            x: views::TabX { mirror: true, ..Default::default() }, path,
        }
    }

    /// Keep mirrors equal to the editable tab of the same file (rope clone is O(1), so this is cheap each frame).
    pub(crate) fn sync_mirrors(&mut self) {
        if !self.tabs.iter().any(|t| t.x.mirror) { return; }
        for mi in 0..self.tabs.len() {
            if !self.tabs[mi].x.mirror { continue; }
            let path = self.tabs[mi].path.clone();
            let Some(pi) = self.tabs.iter().position(|t| !t.x.mirror && t.diff.is_none() && matches!(t.x.view, views::View::Text) && t.path == path) else { continue };
            let nb = match (&self.tabs[pi].buf, &self.tabs[mi].buf) {
                (Buf::Map(d), Buf::Map(m)) if std::sync::Arc::ptr_eq(d, m) => continue,
                (Buf::Edit(e), Buf::Edit(m)) if e.version == m.version && e.rope.len_chars() == m.rope.len_chars() => continue,
                (Buf::Err(a), Buf::Err(b)) if a == b => continue,
                (Buf::Map(d), _) => Buf::Map(d.clone()),
                (Buf::Edit(e), _) => Buf::Edit(e.mirror()),
                (Buf::Err(m), _) => Buf::Err(m.clone()),
            };
            let t = &mut self.tabs[mi];
            t.buf = nb;
            let last = t.buf.last_pos();
            if t.sel.head.line > last.line || t.sel.anchor.line > last.line { t.sel = Sel::at(last); }
        }
    }

    /// After a real tab closed: when only mirrors of its file remain, the first one becomes the editable tab.
    pub(crate) fn promote_mirror(&mut self, path: &PathBuf) {
        if self.tabs.iter().any(|t| !t.x.mirror && t.diff.is_none() && matches!(t.x.view, views::View::Text) && &t.path == path) { return; }
        if let Some(t) = self.tabs.iter_mut().find(|t| t.x.mirror && &t.path == path) {
            t.x.mirror = false;
            t.name = name_of(&t.path);
            t.hint = None;
        }
    }

    /// Open a second view of tab `i` in pane `to` (mirror for text, fresh viewer for image / database, move for diffs).
    fn dup_tab_into(&mut self, i: usize, to: usize, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get(i) else { return };
        let (id, path) = (t.id, t.path.clone());
        if t.diff.is_some() {
            let from = self.panes.group_of(id);
            if from.is_none_or(|f| self.panes.groups[f].ids.len() < 2) {
                if let Some(t) = self.tabs.get_mut(i) { t.hint = Some("A diff cannot be shown twice: open another tab in this pane first".into()); }
                cx.notify();
                return;
            }
            self.panes.move_tab(id, to);
            self.activate(i, cx);
            return;
        }
        self.panes.focus = to.min(self.panes.len() - 1);
        match &t.x.view {
            views::View::Text => { let m = self.make_mirror(i); self.tabs.push(m); self.activate(self.tabs.len() - 1, cx); }
            views::View::Image(_) => self.open_image_tab(path, cx),
            views::View::Sql(_) => self.open_sqlite_tab(path, cx),
        }
    }

    /// "Split Right" on tab `i`.
    pub(crate) fn split_tab(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(id) = self.tab_id(i) else { return };
        let Some(g) = self.panes.group_of(id) else { return };
        let to = self.panes.split_target(g);
        self.dup_tab_into(i, to, cx);
        self.panes.prune_empty();
        self.sync_active();
        cx.notify();
    }

    /// "Move to Next Pane" for tab `i` (creates a pane when it is the last one and there is room).
    pub(crate) fn move_tab_side(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(id) = self.tab_id(i) else { return };
        let Some(g) = self.panes.group_of(id) else { return };
        let to = self.panes.split_target(g);
        if self.panes.move_tab(id, to).is_none() { self.panes.prune_empty(); }
        self.panes.prune_empty();
        self.sync_active();
        if let Some(a) = self.panes.active_id().and_then(|id| self.tab_ix(id)) { self.activate(a, cx); }
        cx.notify();
    }

    /// Split the focused pane's active tab to the right (Ctrl+\).
    pub(crate) fn split_active(&mut self, cx: &mut Context<Self>) {
        if self.tabs.get(self.active).is_some() { let i = self.active; self.split_tab(i, cx); }
    }

    /// Open `path` in the pane to the right of the focused one.
    pub(crate) fn open_side(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let src = self.panes.focus;
        let to = self.panes.split_target(src);
        let here = self.tabs.iter().position(|t| t.diff.is_none() && t.path == path && self.panes.group_of(t.id) == Some(to));
        if let Some(i) = here { self.selected = Some(path); self.activate(i, cx); return; }
        self.panes.focus = to;
        match self.tabs.iter().position(|t| t.diff.is_none() && !t.x.mirror && t.path == path) {
            Some(i) => { self.selected = Some(path); self.dup_tab_into(i, to, cx); }
            None => self.open_file(path, cx),
        }
        self.panes.prune_empty();
        self.sync_active();
        cx.notify();
    }

    /// Close the focused pane, moving its tabs into the neighbour.
    pub(crate) fn join_focused(&mut self, cx: &mut Context<Self>) {
        let g = self.panes.focus;
        if self.panes.join(g).is_some() {
            self.sync_active();
            if let Some(i) = self.panes.active_id().and_then(|id| self.tab_ix(id)) { self.activate(i, cx); }
        }
        cx.notify();
    }

    pub(crate) fn tab_menu_open(&mut self, i: usize, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.menu = None; self.col_menu = None; self.tmenu = None; self.lang_menu = None;
        self.pui.menu = self.tab_id(i).map(|id| (id, at));
        cx.notify();
    }

    pub(crate) fn tab_menu_act(&mut self, id: u64, a: TMAct, cx: &mut Context<Self>) {
        self.pui.menu = None;
        let Some(i) = self.tab_ix(id) else { return };
        match a { TMAct::Split => self.split_tab(i, cx), TMAct::MoveSide => self.move_tab_side(i, cx), TMAct::Close => self.request_close(i, cx) }
        cx.notify();
    }

    pub(crate) fn tab_menu_popup(&self, p: Palette, cx: &mut Context<Self>) -> Option<Div> {
        let (id, at) = self.pui.menu?;
        let items = [("Split Right", TMAct::Split), ("Move to Next Pane", TMAct::MoveSide), ("Close", TMAct::Close)];
        let (w, h) = (200.0f32, items.len() as f32 * 28.0 + 10.0);
        let x = f32::from(at.x).min(self.vp_w - w - 4.0).max(4.0);
        let y = f32::from(at.y).min(self.vp_h - h - 4.0).max(4.0);
        let bg: Hsla = if self.mode.is_dark() { hsla(0., 0., 0.17, 1.) } else { hsla(0., 0., 0.98, 1.) };
        Some(div().absolute().top(px(y)).left(px(x)).occlude().w(px(w)).p_1().rounded(px(RADIUS)).bg(bg).shadow_lg()
            .border_1().border_color(p.border).text_sm().text_color(p.fg).flex().flex_col()
            .children(items.into_iter().enumerate().map(|(k, (label, act))| {
                h_flex().id(("tmn", k)).h(px(28.)).px_2().items_center().rounded(px(theme::CTRL)).cursor_pointer()
                    .hover(|d| d.bg(p.hover)).active(|d| d.bg(p.border))
                    .tooltip(crate::tip(match act { TMAct::Split => "Show this tab in a second pane on the right", TMAct::MoveSide => "Move this tab to the neighbouring pane", TMAct::Close => "Close this tab; asks first if it has unsaved changes" })).on_click(cx.listener(move |this, _, _, cx| this.tab_menu_act(id, act, cx)))
                    .child(label)
            })))
    }

    pub(crate) fn hscroll_tab(&mut self, id: u64, dx: f32) {
        let b = self.pui.tb[self.panes.group_of(id).unwrap_or(0).min(MAX_PANES - 1)].get();
        let Some(ti) = self.tab_ix(id) else { return };
        let (cw, bw) = (self.cw, self.blame_w_for(ti));
        let t = &mut self.tabs[ti];
        let view = (f32::from(b.size.width) - bw - gutter_w(t.buf.line_count(), cw) - 16.0).max(40.0);
        let max = (t.max_w.get() + 40.0 - view).max(0.0);
        t.hscroll = (t.hscroll + dx).clamp(0.0, max);
    }

    /// The whole editor region: one body per pane, dividers, find / goto overlays on the focused pane.
    pub(crate) fn panes_view(&self, p: Palette, cx: &mut Context<Self>, st: &mut StatusInfo) -> Div {
        let n = self.panes.len();
        let none = hsla(0., 0., 0., 0.);
        let rb = self.pui.row.clone();
        let mut row = div().relative().flex_1().min_w_0().min_h_0().flex().flex_row().bg(p.editor).overflow_hidden()
            .child(canvas(move |b, _, _| rb.set(b), |_, _, _, _| {}).absolute().size_full());
        for gi in 0..n {
            let g = &self.panes.groups[gi];
            let focused = gi == self.panes.focus;
            let ti = g.active.and_then(|id| self.tab_ix(id));
            let mut local = StatusInfo::default();
            let body = self.tab_body(gi, ti, focused, p, cx, &mut local);
            if focused { *st = local; }
            let mut pane = v_flex().id(("pane", gi)).relative().min_w_0().min_h_0().h_full().overflow_hidden().bg(p.editor);
            if n == 1 { pane = pane.flex_1().min_w_0(); } else {
                pane = pane.flex_1().min_w(px(MIN_W)).when(gi > 0, |d| d.border_l_1().border_color(p.border));
                pane.style().flex_grow = Some((g.w * n as f32).max(0.05));
            }
            if n > 1 {
                let tab = ti.and_then(|i| self.tabs.get(i));
                let dirty = tab.is_some_and(|t| matches!(&t.buf, Buf::Edit(e) if e.dirty()));
                pane = pane.child(div().h(px(2.)).w_full().flex_none().bg(if focused { p.accent } else { none }))
                    .child(h_flex().h(px(24.)).w_full().flex_none().pl_2().pr_1().gap_1().items_center().border_b_1().border_color(p.border).text_xs()
                        .text_color(if focused { p.fg } else { p.fg_dim })
                        .children(tab.map(|t| crate::icon_img(crate::fileicons::file_id(&name_of(&t.path))).w(px(13.)).h(px(13.))))
                        .child(div().id(("ptitle", gi)).tooltip(crate::tip(tab.map(|t| if t.path.as_os_str().is_empty() { t.name.to_string() } else { t.path.display().to_string() }).unwrap_or_else(|| "Empty pane".to_string()))).flex_1().min_w_0().truncate().child(tab.map(|t| t.name.clone()).unwrap_or_else(|| "(empty)".into())))
                        .children(dirty.then(|| div().id(("pdirty", gi)).tooltip(crate::tip("This file has unsaved changes")).child("\u{25CF}")))
                        .child(div().id(("pclose", gi)).w(px(18.)).h(px(18.)).flex_none().flex().items_center().justify_center().rounded(px(4.)).cursor_pointer()
                            .hover(|d| d.bg(p.border).text_color(p.fg))
                            .tooltip(crate::tip("Close this pane and merge it into its neighbour; the tabs stay open")).on_click(cx.listener(move |this, _, _, cx| { this.panes.focus_group(gi); this.join_focused(cx); cx.stop_propagation(); }))
                            .child("\u{00D7}")));
            }
            pane = pane.child(body);
            if focused {
                if self.find_open { pane = pane.child(self.find_panel(p, cx)); }
                if let Some(buf) = self.goto.clone() {
                    let total = ti.and_then(|i| self.tabs.get(i)).map(|t| t.buf.line_count()).unwrap_or(0);
                    pane = pane.child(div().absolute().top(px(14.)).right(px(24.)).w(px(280.)).p_3().rounded(px(RADIUS)).bg(p.panel).border_1().border_color(p.border)
                        .flex().flex_col().gap_2()
                        .child(div().text_xs().text_color(p.fg_dim).child(format!("Go to line (1 - {total}). Enter go, Esc cancel")))
                        .child(div().id("goto-in").tooltip(crate::tip("Type a line number, Enter jumps to it, Esc cancels")).h(px(28.)).px_2().flex().items_center().rounded(px(theme::CTRL)).bg(p.editor).border_1().border_color(p.accent)
                            .font_family(theme::mono_font()).text_sm().child(format!("{buf}|"))));
                }
            }
            let pane = pane
                .capture_any_mouse_down(cx.listener(move |this, _, _, cx| this.focus_pane(gi, cx)));
            row = row.child(pane);
        }
        let mut cum = 0.0f32;
        for i in 0..n.saturating_sub(1) {
            cum += self.panes.groups[i].w;
            row = row.child(div().id(("pdiv", i)).absolute().top_0().bottom_0().left(relative(cum)).ml(px(-2.)).w(px(5.)).cursor_col_resize().tooltip(crate::tip("Drag to resize the panes"))
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| { this.pui.drag = Some(i); cx.stop_propagation(); cx.notify(); })));
        }
        row
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn p3() -> Panes { // [1,2] [3] [4,5]
        let mut p = Panes::default();
        p.add(1); p.add(2);
        let g = p.split_target(0); assert_eq!(g, 1);
        p.add_to(1, 3);
        let g = p.split_target(1); assert_eq!(g, 2);
        p.add_to(2, 4); p.add_to(2, 5);
        p
    }

    #[test]
    fn add_and_activate() {
        let mut p = Panes::default();
        p.add(1); p.add(2); p.add(2);
        assert_eq!(p.ids(0), &[1, 2]);
        assert_eq!(p.active_id(), Some(2));
        assert!(p.activate(1));
        assert_eq!(p.active_id(), Some(1));
        assert!(!p.activate(99));
    }

    #[test]
    fn split_creates_up_to_three_then_reuses() {
        let mut p = p3();
        assert_eq!(p.len(), 3);
        assert_eq!(p.focus, 2);
        assert_eq!(p.split_target(2), 1, "last pane at the limit: left neighbour");
        assert_eq!(p.split_target(0), 1);
        assert_eq!(p.split_target(1), 2);
        assert_eq!(p.len(), 3);
        for g in &p.groups { assert!((g.w - 1.0 / 3.0).abs() < 1e-4); }
    }

    #[test]
    fn activate_moves_focus_to_owning_pane() {
        let mut p = p3();
        assert!(p.activate(2));
        assert_eq!((p.focus, p.active_id()), (0, Some(2)));
        assert!(p.activate(4));
        assert_eq!((p.focus, p.active_id()), (2, Some(4)));
        p.focus_group(1);
        assert_eq!(p.active_id(), Some(3));
        assert!(!p.focus_group(7));
    }

    #[test]
    fn remove_picks_left_then_right_neighbour() {
        let mut p = Panes::default();
        for i in 1..=4 { p.add(i); }
        p.activate(3);
        p.remove(3);
        assert_eq!(p.active_id(), Some(2));
        p.activate(1);
        p.remove(1);
        assert_eq!(p.active_id(), Some(2), "first tab closed: the right one");
        p.remove(4); // inactive tab: active unchanged
        assert_eq!(p.active_id(), Some(2));
    }

    #[test]
    fn closing_last_tab_removes_the_pane_and_fixes_focus() {
        let mut p = p3();
        p.remove(3); // middle pane has a single tab
        assert_eq!(p.len(), 2);
        assert_eq!(p.ids(1), &[4, 5]);
        assert!(p.focus < 2);
        let mut p = p3();
        p.activate(5); // focus pane 2
        p.remove(4); p.remove(5);
        assert_eq!(p.len(), 2);
        assert_eq!(p.focus, 1);
        let s: f32 = p.groups.iter().map(|g| g.w).sum();
        assert!((s - 1.0).abs() < 1e-4);
        // the very last tab of the very last pane leaves one empty pane
        let mut q = Panes::default(); q.add(1); q.remove(1);
        assert_eq!((q.len(), q.active_id()), (1, None));
    }

    #[test]
    fn closing_in_earlier_pane_keeps_focus_on_same_pane() {
        let mut p = p3();
        p.activate(5);
        assert_eq!(p.focus, 2);
        p.remove(3);
        assert_eq!(p.focus, 1, "focus index shifts with the removed pane");
        assert_eq!(p.active_id(), Some(5));
    }

    #[test]
    fn move_tab_between_panes() {
        let mut p = p3();
        assert_eq!(p.move_tab(1, 1), Some(1));
        assert_eq!(p.ids(0), &[2]);
        assert_eq!(p.ids(1), &[3, 1]);
        assert_eq!(p.active_id(), Some(1));
        assert_eq!(p.move_tab(1, 1), None, "already there");
        // moving the only tab of a pane drops that pane and renumbers the target
        assert_eq!(p.move_tab(2, 2), Some(1));
        assert_eq!(p.len(), 2);
        assert_eq!(p.ids(1), &[4, 5, 2]);
        assert_eq!(p.active_id(), Some(2));
    }

    #[test]
    fn join_merges_into_left_neighbour_or_right_for_first() {
        let mut p = p3();
        assert_eq!(p.join(1), Some(0));
        assert_eq!(p.ids(0), &[1, 2, 3]);
        assert_eq!(p.len(), 2);
        assert_eq!(p.active_id(), Some(3));
        assert_eq!(p.join(0), Some(0));
        assert_eq!(p.len(), 1);
        assert_eq!(p.ids(0), &[4, 5, 1, 2, 3]);
        assert_eq!(p.join(0), None);
    }

    #[test]
    fn focus_step_wraps() {
        let mut p = p3();
        p.focus_group(0);
        p.focus_step(-1); assert_eq!(p.focus, 2);
        p.focus_step(1); assert_eq!(p.focus, 0);
        p.focus_step(1); assert_eq!(p.focus, 1);
    }

    #[test]
    fn prune_and_add_to_clamp() {
        let mut p = Panes::default();
        p.add(1);
        let g = p.split_target(0);
        assert_eq!((g, p.len()), (1, 2));
        p.prune_empty();
        assert_eq!(p.len(), 1);
        p.add_to(9, 2); // out of range index clamps
        assert_eq!(p.ids(0), &[1, 2]);
    }

    #[test]
    fn divider_clamps_to_min_width() {
        let mut p = p3();
        let total = 900.0;
        p.set_boundary(0, 10.0, total);
        let w = p.widths(total);
        assert!((w[0] - MIN_W).abs() < 0.5, "{w:?}");
        assert!((w.iter().sum::<f32>() - total).abs() < 0.5);
        p.set_boundary(0, 5000.0, total);
        let w = p.widths(total);
        assert!((w[1] - MIN_W).abs() < 0.5 && (w[2] - 300.0).abs() < 0.5, "{w:?}");
        p.set_boundary(1, 450.0, total);
        let w = p.widths(total);
        assert!(w.iter().all(|x| *x >= MIN_W - 0.5), "{w:?}");
        assert!((w.iter().sum::<f32>() - total).abs() < 0.5);
        p.set_boundary(5, 1.0, total); // no such divider: no-op
    }
}

impl Nib {
    /// Content of pane `pi` showing tab `ti`: text editor (gutter, blame, selection, find marks), diff, image, database, preview wrapper.
    /// `st` receives the status bar texts (the caller keeps the focused pane's).
    pub(crate) fn tab_body(&self, pi: usize, ti: Option<usize>, focused: bool, p: Palette, cx: &mut Context<Self>, st: &mut StatusInfo) -> AnyElement {
        let tab = ti.and_then(|i| self.tabs.get(i));
        let ti = ti.unwrap_or(0);
        let cw = self.cw;
        let body: AnyElement = match tab {
            None => {
                let msg = match &self.target {
                    Target::Folder(d) => format!("Folder: {}\n\nOpen a file from the tree.", d.display()),
                    _ => format!("{}\n\nOpen a file or folder:\n  {} <path>", branding::APP_NAME, branding::BIN_NAME),
                };
                v_flex().flex_1().p_4().text_sm().text_color(p.fg_dim).children(msg.lines().map(|l| div().child(l.to_string()))).into_any_element()
            }
            Some(t) if t.diff.is_some() => {
                st.left = match t.diff.as_ref() { Some(d) if d.commit.as_deref() == Some(compare::CMP_TAG) => format!("Compare: {}", d.msg), _ => format!("Git: {}", t.path.display()) };
                self.diff_view(ti, p, cx).into_any_element()
            }
            Some(t) if matches!(t.x.view, views::View::Image(_)) => {
                st.left = format!("File: {}", t.path.display());
                if let views::View::Image(s) = &t.x.view { st.right = s.status(); }
                self.image_view(ti, p, cx)
            }
            Some(t) if matches!(t.x.view, views::View::Sql(_)) => {
                st.left = format!("Database: {}", t.path.display());
                if let views::View::Sql(s) = &t.x.view { st.right.push(format!("{} tables", s.tables.len())); }
                self.sql_view(ti, p, cx)
            }
            Some(t) => {
                st.left = t.hint.clone().unwrap_or_else(|| format!("File: {}", t.path.display()));
                match (&t.buf, t.buf.snap()) {
                    (Buf::Err(e), _) => {
                        div().p_4().text_sm().text_color(p.fg_dim).child(format!("Cannot open: {e}")).into_any_element()
                    }
                    (_, None) => div().into_any_element(),
                    (buf, Some(snap)) => {
                        let total = buf.line_count();
                        let head = t.sel.head;
                        let ready = !matches!(buf, Buf::Map(d) if !d.ready());
                        st.right.push(if ready { format!("Ln {}, Col {}", head.line + 1, head.col + 1) } else { "Indexing…".into() });
                        if !t.sel.is_empty() { let (a, b) = t.sel.range(); st.right.push(if a.line == b.line { format!("{} selected", b.col - a.col) } else { format!("{} lines selected", b.line - a.line + 1) }); }
                        st.right.push(fsys::fmt_size(match buf { Buf::Map(d) => d.size, Buf::Edit(e) => e.rope.len_bytes() as u64, _ => 0 }));
                        let ver = match buf { Buf::Edit(e) => e.version + 1, _ => 0 };
                        t.hl.borrow_mut().sync(&snap, ver);
                        st.lang = Some(t.hl.borrow().label());
                        let hlc = t.hl.clone();
                        let gw = gutter_w(total, cw);
                        let bdata = t.blame.data.clone().filter(|d| d.lines.len() <= total && d.lines.len() + 1 >= total);
                        if let Some(h) = &t.blame.skip { st.right.push(h.clone()); }
                        let bgut = if self.blame_gutter { bdata.clone() } else { None };
                        let binl = if self.blame_inline { bdata.clone() } else { None };
                        let bw = self.blame_w_for(ti);
                        let weak = cx.entity().downgrade();
                        let bnow = blame::now();
                        let avail = (f32::from(self.pui.tb[pi].get().size.width) - bw - gw - 16.0).max(40.0);
                        let (s0, s1) = t.sel.range();
                        let sel_empty = t.sel.is_empty();
                        let matches = if self.find_open && focused { self.find.matches.clone() } else { Arc::new(vec![]) };
                        let cur_m = if focused { self.find.cur } else { None };
                        let hs = t.hscroll;
                        let max_w = t.max_w.clone();
                        let tid = t.id;
                        let mh: Hsla = rgba(0xd7a43a55).into();
                        let mcur: Hsla = rgba(0xf2c94caa).into();
                        let list = uniform_list(("doc", ti), total, move |range, _w, _cx| {
                            let rows = snap.lines(range.clone());
                            let spans = hlc.borrow_mut().spans(&rows);
                            range.zip(rows).zip(spans).map(|((i, (off, text)), sp)| {
                                let width = disp_width(&text);
                                max_w.set(max_w.get().max(width as f32 * cw + cw));
                                let mut layers: Vec<Div> = vec![];
                                let rect = |a: usize, n: usize, c: Hsla| div().absolute().top_0().h_full().left(px(a as f32 * cw - hs)).w(px(n as f32 * cw)).bg(c);
                                if !sel_empty && i >= s0.line && i <= s1.line {
                                    let a = if i == s0.line { disp_col(&text, s0.col) } else { 0 };
                                    let (b, ext) = if i == s1.line { (disp_col(&text, s1.col), 0) } else { (width, 1) };
                                    if b + ext > a { layers.push(rect(a, b + ext - a, p.selection)); }
                                }
                                if !matches.is_empty() {
                                    let (ls, le) = (off as u64, (off + text.len()) as u64);
                                    let mut k = matches.partition_point(|m| m.1 <= ls);
                                    let mut n = 0;
                                    let tb = text.as_bytes();
                                    while k < matches.len() && matches[k].0 < le.max(ls + 1) && n < 64 {
                                        let m = matches[k];
                                        let cs = tb[..((m.0.saturating_sub(ls)) as usize).min(tb.len())].iter().filter(|&&x| (x & 0xC0) != 0x80).count();
                                        let ce = tb[..((m.1.saturating_sub(ls)) as usize).min(tb.len())].iter().filter(|&&x| (x & 0xC0) != 0x80).count();
                                        let (a, b) = (disp_col(&text, cs), disp_col(&text, ce));
                                        if b > a { layers.push(rect(a, b - a, if Some(k) == cur_m { mcur } else { mh })); }
                                        k += 1; n += 1;
                                    }
                                }
                                if i == head.line && focused {
                                    layers.push(div().absolute().top_0().h_full().w(px(2.)).left(px(disp_col(&text, head.col) as f32 * cw - hs)).bg(p.fg));
                                }
                                let mut inl = None;
                                if i == head.line {
                                    if let Some(c) = binl.as_ref().and_then(|d| d.at(i)) {
                                        let label = blame::inline_text(c, bnow);
                                        let left = (width as f32 + 3.0) * cw - hs;
                                        if left + label.chars().count() as f32 * cw * 0.9 + 8.0 <= avail { inl = Some(blame::inline_label(i, label, left, &p, &weak)); }
                                    }
                                }
                                let gcell = bgut.as_ref().map(|d| match d.at(i) {
                                    Some(c) => blame::gutter_cell(i, c, d.first(i), bnow, &p, &weak).into_any_element(),
                                    None => div().w(px(blame::GUTTER_W)).flex_none().into_any_element(),
                                });
                                h_flex().h(px(LINE_H)).w_full().flex_none().children(gcell)
                                    .child(div().w(px(gw)).flex_none().pr(px(14.)).text_right().text_color(p.fg_dim).child((i + 1).to_string()))
                                    .child(div().relative().flex_1().min_w_0().h_full().overflow_hidden().children(layers).children(inl)
                                        .child(div().absolute().top_0().left(px(-hs)).whitespace_nowrap().text_color(p.fg).child(styled_line(&text, sp, &p))))
                            }).collect::<Vec<_>>()
                        }).size_full().track_scroll(&t.scroll);
                        let bounds = self.pui.tb[pi].clone();
                        let view_w = (f32::from(self.pui.tb[pi].get().size.width) - bw - gw - 16.0).max(40.0);
                        let mw = t.max_w.get() + 40.0;
                        let hbar = (mw > view_w + 1.0).then(|| {
                            let thumb = (view_w / mw).clamp(0.05, 1.0);
                            let max = (mw - view_w).max(1.0);
                            div().absolute().bottom(px(2.)).left(px(gw + bw)).right(px(14.)).h(px(6.))
                                .child(div().absolute().top_0().h_full().rounded(px(3.)).bg(p.fg_dim.opacity(0.4))
                                    .left(px((view_w * (1.0 - thumb)) * (t.hscroll / max).clamp(0.0, 1.0))).w(px(view_w * thumb)))
                        });
                        div().relative().flex_1().min_h_0().pt(px(PAD)).font_family(theme::mono_font()).text_size(px(FONT_PX)).cursor_text()
                            .child(canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {}).absolute().size_full())
                            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _w, cx| {
                                this.find_active = false;
                                this.blame_dismiss();
                                let b = this.tb();
                                if f32::from(ev.position.x - b.origin.x) > f32::from(b.size.width) - 16.0 { return; }
                                let Some(pos) = this.pos_at(ev.position) else { return };
                                let Some(t) = this.tabs.get_mut(this.active) else { return };
                                match ev.click_count {
                                    2 => { let (a, b) = buf::word_at(&t.buf.line_text(pos.line), pos.col); t.sel = Sel { anchor: Pos { line: pos.line, col: a }, head: Pos { line: pos.line, col: b } }; }
                                    n if n >= 3 => { let l = t.buf.line_len(pos.line); t.sel = Sel { anchor: Pos { line: pos.line, col: 0 }, head: Pos { line: pos.line, col: l } }; }
                                    _ => { if ev.modifiers.shift { t.sel.head = pos; } else { t.sel = Sel::at(pos); this.dragging = true; } }
                                }
                                if ev.click_count == 1 && ev.modifiers.shift { this.dragging = true; }
                                if let Some(t) = this.tabs.get_mut(this.active) { t.goal = None; }
                                cx.notify();
                            }))
                            .on_scroll(cx.listener(move |this, ev: &ScrollEvent, _w, cx| {
                                let (dx, dy) = match ev.delta { ScrollDelta::Pixels(p) => (f32::from(p.x), f32::from(p.y)), ScrollDelta::Lines(l) => (l.x * 60.0, l.y * 60.0) };
                                let d = if ev.modifiers.shift { dy } else { dx };
                                this.blame_dismiss();
                                if d != 0.0 { this.hscroll_tab(tid, -d); cx.notify(); }
                            }))
                            .child(list).children(if focused { self.blame_card(p, cx) } else { None }).child(Scrollbar::vertical(&t.scroll)).children(hbar).into_any_element()
                    }
                }
            }
        };
        let body = match tab.filter(|t| crate::structview::applies(t)) { Some(_) => self.sv_body(ti, body, p, cx), None => body };
        let body = match tab.filter(|t| t.diff.is_none() && matches!(t.x.view, views::View::Text) && !matches!(t.buf, Buf::Err(_))).and_then(|t| views::preview_kind(&t.path).map(|k| (t, k))) {
            Some((t, kind)) => {
                let mode = t.x.pmode;
                let wrap = |e: AnyElement| div().flex_1().min_w_0().h_full().flex().flex_col().child(e);
                let content: AnyElement = match mode {
                    views::PMode::Source => body,
                    views::PMode::Preview => self.preview_view(ti, p, cx),
                    views::PMode::Split => h_flex().flex_1().min_h_0().child(wrap(body)).child(div().w(px(1.)).h_full().flex_none().bg(p.border)).child(wrap(self.preview_view(ti, p, cx))).into_any_element(),
                };
                v_flex().flex_1().min_w_0().min_h_0().child(self.preview_bar(ti, kind, p, cx)).child(content).into_any_element()
            }
            None => body,
        };
        body
    }
}
