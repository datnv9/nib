//! SQLite viewer tab: table list, paged grid, schema, read-only query panel. All database work runs on the background executor
//! (each job opens its own read-only handle via nib-sqlite), so the UI never blocks.
use nib_sqlite::{Cell as SCell, Db, Page, TableInfo, TableKind};

use super::*;
use crate::views::View;

pub const PAGE: usize = 200;
const ROW_H: f32 = 24.0;
const HEAD_H: f32 = 26.0;
const QUERY_TIMEOUT_MS: u64 = 30_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Gid { Main, Query }

// ---------------- pure helpers (unit tested) ----------------

/// Click on a column header: none -> ascending -> descending -> none.
pub fn next_order(cur: &Option<(String, bool)>, col: &str) -> Option<(String, bool)> {
    match cur {
        Some((c, true)) if c == col => Some((col.to_string(), false)),
        Some((c, false)) if c == col => None,
        _ => Some((col.to_string(), true)),
    }
}

/// Text shown in a grid cell: one line, capped.
pub fn cell_text(c: &SCell) -> String {
    let s = c.to_string();
    let one: String = s.chars().take(300).map(|ch| if ch == '\n' || ch == '\r' || ch == '\t' { ' ' } else { ch }).collect();
    if s.chars().count() > 300 { format!("{one}...") } else { one }
}

/// Full text for the clipboard.
pub fn copy_cell(c: &SCell) -> String { c.to_string() }

/// One row as tab separated text.
pub fn copy_row(r: &[SCell]) -> String { r.iter().map(|c| c.to_string().replace(['\t', '\n', '\r'], " ")).collect::<Vec<_>>().join("\t") }

/// Column widths in px from the header and the first rows.
pub fn auto_widths(cols: &[String], rows: &[Vec<SCell>], cw: f32) -> Vec<f32> {
    (0..cols.len()).map(|i| {
        let mut n = cols[i].chars().count() + 2;
        for r in rows.iter().take(100) { if let Some(c) = r.get(i) { n = n.max(cell_text(c).chars().count().min(60)); } }
        (n as f32 * cw + 20.0).clamp(64.0, 380.0)
    }).collect()
}

/// "Rows 1-200 of 1,234" style label; `total` is capped by the backend (shown as "at least").
pub fn range_label(page_no: u64, shown: usize, total: Option<u64>) -> String {
    if shown == 0 { return "No rows".into(); }
    let a = page_no * PAGE as u64 + 1;
    let b = a + shown as u64 - 1;
    match total {
        Some(t) if t >= nib_sqlite::COUNT_CAP => format!("Rows {a}-{b} of at least {}", group(t)),
        Some(t) => format!("Rows {a}-{b} of {}", group(t)),
        None => format!("Rows {a}-{b}"),
    }
}

pub fn group(n: u64) -> String {
    let s = n.to_string();
    let mut o = String::new();
    for (i, c) in s.chars().enumerate() { if i > 0 && (s.len() - i) % 3 == 0 { o.push(','); } o.push(c); }
    o
}

/// Is there a page after this one?
pub fn has_next(page_no: u64, shown: usize, total: Option<u64>) -> bool {
    match total { Some(t) => (page_no + 1) * PAGE as u64 > 0 && (page_no + 1) * (PAGE as u64) < t, None => shown >= PAGE }
}

/// SQL string literal.
pub fn sql_lit(s: &str) -> String { format!("'{}'", s.replace('\'', "''")) }

/// Multi-line text field (query box).
#[derive(Default, Clone)]
pub struct MultiInput { pub text: String, pub cur: usize }

impl MultiInput {
    fn byte(&self, ci: usize) -> usize { self.text.char_indices().nth(ci).map(|x| x.0).unwrap_or(self.text.len()) }
    fn len(&self) -> usize { self.text.chars().count() }
    #[cfg(test)]
    pub fn set(&mut self, s: &str) { self.text = s.replace("\r\n", "\n").replace('\r', "\n"); self.cur = self.len(); }
    pub fn insert(&mut self, s: &str) {
        let s = s.replace("\r\n", "\n").replace('\r', "\n");
        let b = self.byte(self.cur);
        self.text.insert_str(b, &s);
        self.cur += s.chars().count();
    }
    /// (line, column) of the cursor.
    pub fn line_col(&self) -> (usize, usize) {
        let before: String = self.text.chars().take(self.cur).collect();
        let line = before.matches('\n').count();
        let col = before.rsplit('\n').next().map(|l| l.chars().count()).unwrap_or(0);
        (line, col)
    }
    fn line_start(&self, line: usize) -> usize {
        if line == 0 { return 0; }
        let mut seen = 0;
        for (i, c) in self.text.chars().enumerate() { if c == '\n' { seen += 1; if seen == line { return i + 1; } } }
        self.len()
    }
    fn line_len(&self, line: usize) -> usize { self.text.split('\n').nth(line).map(|l| l.chars().count()).unwrap_or(0) }
    /// Handle one key; true when consumed.
    pub fn key(&mut self, key: &str, ch: Option<&str>) -> bool {
        let n = self.len();
        match key {
            "left" => self.cur = self.cur.saturating_sub(1),
            "right" => self.cur = (self.cur + 1).min(n),
            "home" => { let (l, _) = self.line_col(); self.cur = self.line_start(l); }
            "end" => { let (l, _) = self.line_col(); self.cur = self.line_start(l) + self.line_len(l); }
            "up" => { let (l, c) = self.line_col(); if l > 0 { self.cur = self.line_start(l - 1) + c.min(self.line_len(l - 1)); } }
            "down" => { let (l, c) = self.line_col(); if l + 1 < self.text.split('\n').count() { self.cur = self.line_start(l + 1) + c.min(self.line_len(l + 1)); } }
            "enter" => self.insert("\n"),
            "tab" => self.insert("  "),
            "backspace" => { if self.cur > 0 { let (a, b) = (self.byte(self.cur - 1), self.byte(self.cur)); self.text.replace_range(a..b, ""); self.cur -= 1; } }
            "delete" => { if self.cur < n { let (a, b) = (self.byte(self.cur), self.byte(self.cur + 1)); self.text.replace_range(a..b, ""); } }
            _ => match ch { Some(c) if !c.chars().any(|c| c.is_control()) => self.insert(c), _ => return false },
        }
        true
    }
}

// ---------------- state ----------------

pub struct SqlState {
    pub path: PathBuf,
    pub tables: Vec<TableInfo>,
    pub loaded: bool,
    pub err: Option<String>,
    pub sel: Option<usize>,
    pub page_no: u64,
    pub order: Option<(String, bool)>,
    pub main: Option<Page>,
    pub main_busy: bool,
    pub main_err: Option<String>,
    pub schema: bool,
    pub create_sql: Option<String>,
    pub q: MultiInput,
    pub q_focus: bool,
    pub q_open: bool,
    pub qres: Option<Page>,
    pub qerr: Option<String>,
    pub qnote: Option<String>,
    /// Some while a query runs.
    pub cancel: Option<Arc<AtomicBool>>,
    pub gen: u64,
    pub cell: Option<(Gid, usize, usize)>,
    pub vs_main: UniformListScrollHandle,
    pub vs_q: UniformListScrollHandle,
    pub hs_main: ScrollHandle,
    pub hs_q: ScrollHandle,
    pub tlist: UniformListScrollHandle,
    pub w_main: Vec<f32>,
    pub w_q: Vec<f32>,
}

impl SqlState {
    pub fn new(path: PathBuf) -> Self {
        SqlState {
            path, tables: vec![], loaded: false, err: None, sel: None, page_no: 0, order: None, main: None, main_busy: false, main_err: None, schema: false, create_sql: None,
            q: MultiInput::default(), q_focus: false, q_open: true, qres: None, qerr: None, qnote: None, cancel: None, gen: 0, cell: None,
            vs_main: UniformListScrollHandle::new(), vs_q: UniformListScrollHandle::new(), hs_main: ScrollHandle::new(), hs_q: ScrollHandle::new(), tlist: UniformListScrollHandle::new(),
            w_main: vec![], w_q: vec![],
        }
    }
    pub fn table(&self) -> Option<&TableInfo> { self.sel.and_then(|i| self.tables.get(i)) }
    fn page_of(&self, g: Gid) -> Option<&Page> { match g { Gid::Main => self.main.as_ref(), Gid::Query => self.qres.as_ref() } }
}

impl Nib {
    pub(crate) fn open_sqlite_tab(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let id = { self.tab_seq += 1; self.tab_seq };
        self.tabs.push(Tab {
            id, name: name_of(&path), hl: Rc::new(std::cell::RefCell::new(hl::Hl::new(&path))), path: path.clone(), buf: Buf::Err(String::new()), scroll: UniformListScrollHandle::new(), hscroll: 0.0, max_w: Rc::new(Cell::new(0.0)),
            sel: Sel::default(), goal: None, hint: None, diff: None, blame: Default::default(),
            x: views::TabX { view: View::Sql(Box::new(SqlState::new(path.clone()))), ..Default::default() },
        });
        self.activate(self.tabs.len() - 1, cx);
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { Db::open(&path).and_then(|d| d.tables(false)) }).await;
            this.update(cx, |t, cx| {
                if let Some(s) = t.sql_by_id(id) {
                    match r {
                        Ok(v) => { s.sel = (!v.is_empty()).then_some(0); s.tables = v; s.loaded = true; }
                        Err(e) => { s.err = Some(e); s.loaded = true; }
                    }
                }
                t.sql_load_page(id, cx);
                cx.notify();
            }).ok();
        }).detach();
    }

    pub(crate) fn sql_by_id(&mut self, id: u64) -> Option<&mut SqlState> {
        let i = self.tab_ix(id)?;
        match &mut self.tabs[i].x.view { View::Sql(s) => Some(s), _ => None }
    }
    fn sql_ref(&self, id: u64) -> Option<&SqlState> {
        match &self.tabs.iter().find(|t| t.id == id)?.x.view { View::Sql(s) => Some(s), _ => None }
    }
    pub(crate) fn sql_active_pub(&mut self) -> Option<(u64, &mut SqlState)> { self.sql_active() }
    fn sql_active(&mut self) -> Option<(u64, &mut SqlState)> {
        let t = self.tabs.get_mut(self.active)?;
        let id = t.id;
        match &mut t.x.view { View::Sql(s) => Some((id, s)), _ => None }
    }

    /// (Re)load the current page of the selected table in the background.
    pub(crate) fn sql_load_page(&mut self, id: u64, cx: &mut Context<Self>) {
        let cw = self.cw;
        let Some(s) = self.sql_by_id(id) else { return };
        let Some(name) = s.table().map(|t| t.name.clone()) else { s.main = None; return };
        s.gen += 1;
        let gen = s.gen;
        s.main_busy = true;
        s.main_err = None;
        let (path, off, order) = (s.path.clone(), s.page_no * PAGE as u64, s.order.clone());
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move {
                let db = Db::open(&path)?;
                db.page(&name, off, PAGE, order.as_ref().map(|(c, a)| (c.as_str(), *a)))
            }).await;
            this.update(cx, |t, cx| {
                if let Some(s) = t.sql_by_id(id) {
                    if s.gen != gen { return; }
                    s.main_busy = false;
                    match r {
                        Ok(p) => { s.w_main = auto_widths(&p.cols, &p.rows, cw); s.main = Some(p); if s.cell.is_some_and(|c| c.0 == Gid::Main) { s.cell = None; } }
                        Err(e) => { s.main = None; s.main_err = Some(e); }
                    }
                }
                cx.notify();
            }).ok();
        }).detach();
    }

    pub(crate) fn sql_select(&mut self, id: u64, ix: usize, cx: &mut Context<Self>) {
        let Some(s) = self.sql_by_id(id) else { return };
        if ix >= s.tables.len() { return; }
        s.sel = Some(ix);
        s.page_no = 0;
        s.order = None;
        s.cell = None;
        s.create_sql = None;
        s.main = None;
        s.vs_main.scroll_to_item_strict(0, ScrollStrategy::Top);
        if s.schema { self.sql_load_schema(id, cx); }
        self.sql_load_page(id, cx);
        cx.notify();
    }

    pub(crate) fn sql_sort(&mut self, id: u64, col: usize, cx: &mut Context<Self>) {
        let Some(s) = self.sql_by_id(id) else { return };
        let Some(name) = s.main.as_ref().and_then(|p| p.cols.get(col).cloned()) else { return };
        s.order = next_order(&s.order, &name);
        s.page_no = 0;
        self.sql_load_page(id, cx);
    }

    pub(crate) fn sql_page_step(&mut self, id: u64, next: bool, cx: &mut Context<Self>) {
        let Some(s) = self.sql_by_id(id) else { return };
        let shown = s.main.as_ref().map(|p| p.rows.len()).unwrap_or(0);
        let total = s.main.as_ref().and_then(|p| p.total);
        if next { if !has_next(s.page_no, shown, total) { return; } s.page_no += 1; } else { if s.page_no == 0 { return; } s.page_no -= 1; }
        s.vs_main.scroll_to_item_strict(0, ScrollStrategy::Top);
        self.sql_load_page(id, cx);
    }

    pub(crate) fn sql_load_schema(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(s) = self.sql_by_id(id) else { return };
        let Some(name) = s.table().map(|t| t.name.clone()) else { return };
        let path = s.path.clone();
        let n2 = name.clone();
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move {
                let db = Db::open(&path)?;
                let q = format!("SELECT sql FROM sqlite_master WHERE name = {}", sql_lit(&n2));
                db.query(&q, Some(1), 5_000, &AtomicBool::new(false))
            }).await;
            this.update(cx, |t, cx| {
                if let Some(s) = t.sql_by_id(id) {
                    if s.table().map(|t| t.name.as_str()) == Some(name.as_str()) {
                        s.create_sql = Some(match r { Ok(p) => p.rows.first().and_then(|r| r.first()).map(|c| c.to_string()).unwrap_or_else(|| "(no CREATE statement)".into()), Err(e) => format!("Error: {e}") });
                    }
                }
                cx.notify();
            }).ok();
        }).detach();
    }

    pub(crate) fn sql_toggle_schema(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(s) = self.sql_by_id(id) else { return };
        s.schema ^= true;
        let need = s.schema && s.create_sql.is_none();
        if need { self.sql_load_schema(id, cx); }
        cx.notify();
    }

    pub(crate) fn sql_run(&mut self, id: u64, cx: &mut Context<Self>) {
        let cw = self.cw;
        let Some(s) = self.sql_by_id(id) else { return };
        if s.cancel.is_some() { return; }
        let sql = s.q.text.trim().trim_end_matches(';').trim().to_string();
        s.qerr = None;
        s.qnote = None;
        if sql.is_empty() { s.qerr = Some("Type a SELECT statement first".into()); cx.notify(); return; }
        let cancel = Arc::new(AtomicBool::new(false));
        s.cancel = Some(cancel.clone());
        s.gen += 1;
        let gen = s.gen;
        let path = s.path.clone();
        let c2 = cancel.clone();
        let t0 = std::time::Instant::now();
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { let db = Db::open(&path)?; db.query(&sql, Some(nib_sqlite::DEFAULT_MAX_ROWS), QUERY_TIMEOUT_MS, &c2) }).await;
            let ms = t0.elapsed().as_millis();
            this.update(cx, |t, cx| {
                if let Some(s) = t.sql_by_id(id) {
                    if s.gen != gen { return; }
                    s.cancel = None;
                    match r {
                        Ok(p) => {
                            let n = p.rows.len();
                            s.qnote = Some(if p.truncated { format!("showing first {} rows (more exist), {ms} ms", group(n as u64)) } else { format!("{} row{}, {ms} ms", group(n as u64), if n == 1 { "" } else { "s" }) });
                            s.w_q = auto_widths(&p.cols, &p.rows, cw);
                            s.qres = Some(p);
                            s.vs_q.scroll_to_item_strict(0, ScrollStrategy::Top);
                        }
                        Err(e) => { s.qres = None; s.qerr = Some(if cancel.load(Ordering::Relaxed) { "Cancelled".to_string() } else { e }); }
                    }
                    if s.cell.is_some_and(|c| c.0 == Gid::Query) { s.cell = None; }
                }
                cx.notify();
            }).ok();
        }).detach();
        cx.notify();
    }

    pub(crate) fn sql_cancel(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(s) = self.sql_by_id(id) { if let Some(c) = &s.cancel { c.store(true, Ordering::Relaxed); } }
        cx.notify();
    }

    pub(crate) fn sql_pick_cell(&mut self, id: u64, g: Gid, r: usize, c: usize, cx: &mut Context<Self>) {
        self.tree_focus = false;
        if let Some(s) = self.sql_by_id(id) { s.cell = Some((g, r, c)); s.q_focus = false; }
        self.find_active = false;
        cx.notify();
    }

    /// Copy the selected cell (or its whole row) to the clipboard.
    pub(crate) fn sql_copy(&mut self, id: u64, row: bool, cx: &mut Context<Self>) {
        let Some(s) = self.sql_by_id(id) else { return };
        let Some((g, r, c)) = s.cell else { return };
        let Some(rw) = s.page_of(g).and_then(|p| p.rows.get(r)) else { return };
        let text = if row { copy_row(rw) } else { rw.get(c).map(copy_cell).unwrap_or_default() };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    /// Keys for the active SQLite tab; true when consumed.
    pub(crate) fn sql_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let k = &ev.keystroke;
        let key = k.key.as_str();
        let (ctrl, shift) = (k.modifiers.control && !k.modifiers.alt, k.modifiers.shift);
        let clip = if ctrl && key == "v" { cx.read_from_clipboard().and_then(|c| c.text()) } else { None };
        let Some((id, s)) = self.sql_active() else { return false };
        if ctrl && key == "enter" { self.sql_run(id, cx); return true; }
        if s.q_focus {
            match key {
                "escape" => s.q_focus = false,
                "v" if ctrl => { if let Some(t) = clip { s.q.insert(&t); } }
                _ if ctrl => {}
                _ => { s.q.key(key, k.key_char.as_deref()); }
            }
            cx.notify();
            return true;
        }
        if ctrl && key == "c" { self.sql_copy(id, shift, cx); return true; }
        false
    }

    // ---------------- view ----------------
    fn sql_grid(&self, id: u64, g: Gid, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let Some(s) = self.sql_ref(id) else { return div().into_any_element() };
        let (page, widths, vs, hs) = match g { Gid::Main => (&s.main, &s.w_main, s.vs_main.clone(), s.hs_main.clone()), Gid::Query => (&s.qres, &s.w_q, s.vs_q.clone(), s.hs_q.clone()) };
        let Some(page) = page else { return div().into_any_element() };
        let total: f32 = widths.iter().sum::<f32>().max(1.0);
        let sorted = if g == Gid::Main { s.order.clone() } else { None };
        let head = h_flex().w(px(total)).h(px(HEAD_H)).flex_none().bg(p.panel).border_b_1().border_color(p.border).children(page.cols.iter().enumerate().map(|(c, name)| {
            let arrow = match &sorted { Some((n, asc)) if n == name => if *asc { " \u{25B2}" } else { " \u{25BC}" }, _ => "" };
            div().id((if g == Gid::Main { "sqlmh" } else { "sqlqh" }, c)).w(px(widths.get(c).copied().unwrap_or(100.))).h_full().flex_none().px_2().flex().items_center().text_xs().font_weight(FontWeight::BOLD)
                .border_r_1().border_color(p.border).overflow_hidden().whitespace_nowrap().text_color(p.fg)
                .tooltip(crate::tip(if g == Gid::Main { format!("{name} - click to sort by this column; click again to reverse, once more to clear") } else { name.clone() })).when(g == Gid::Main, |d| d.cursor_pointer().hover(|d| d.bg(p.hover)).on_click(cx.listener(move |this, _, _, cx| this.sql_sort(id, c, cx))))
                .child(format!("{name}{arrow}"))
        }));
        let n = page.rows.len();
        let list = uniform_list((if g == Gid::Main { "sqlmr" } else { "sqlqr" }, id as usize), n, cx.processor(move |this: &mut Nib, range: std::ops::Range<usize>, _w, cx| {
            let Some(s) = this.sql_ref(id) else { return vec![] };
            let (Some(page), widths) = (s.page_of(g), if g == Gid::Main { &s.w_main } else { &s.w_q }) else { return vec![] };
            let picked = s.cell.filter(|c| c.0 == g);
            range.filter_map(|r| {
                let row = page.rows.get(r)?;
                Some(h_flex().h(px(ROW_H)).w(px(widths.iter().sum::<f32>().max(1.0))).flex_none().when(r % 2 == 1, |d| d.bg(p.hover.opacity(0.35)))
                    .children(row.iter().enumerate().map(|(c, cell)| {
                        let is_sel = picked.is_some_and(|x| x.1 == r && x.2 == c);
                        let dim = matches!(cell, SCell::Null | SCell::Blob { .. });
                        div().id((if g == Gid::Main { "sqlmc" } else { "sqlqc" }, r * 512 + c)).w(px(widths.get(c).copied().unwrap_or(100.))).h_full().flex_none().px_2().flex().items_center()
                            .text_xs().whitespace_nowrap().overflow_hidden().border_r_1().border_color(p.border.opacity(0.5))
                            .when(matches!(cell, SCell::Int(_) | SCell::Real(_)), |d| d.font_family(theme::mono_font()))
                            .text_color(if dim { p.fg_dim } else { p.fg }).when(dim, |d| d.italic())
                            .when(is_sel, |d| d.bg(p.selection))
                            .when(cell_text(cell).chars().count() > 20, |d| d.tooltip(crate::tip(cell_text(cell)))).on_click(cx.listener(move |this, _, _, cx| this.sql_pick_cell(id, g, r, c, cx)))
                            .child(cell_text(cell))
                    })))
            }).collect::<Vec<_>>()
        })).size_full().track_scroll(&vs);
        let grid = div().id((if g == Gid::Main { "sqlmg" } else { "sqlqg" }, id as usize)).size_full().overflow_x_scroll().track_scroll(&hs)
            .child(v_flex().w(px(total)).min_w_full().h_full().child(head).child(div().flex_1().min_h_0().child(list)));
        div().relative().flex_1().min_h_0().min_w_0().child(grid).child(Scrollbar::vertical(&vs)).into_any_element()
    }

    pub(crate) fn sql_view(&self, i: usize, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let Some(t) = self.tabs.get(i) else { return div().into_any_element() };
        let View::Sql(s) = &t.x.view else { return div().into_any_element() };
        let id = t.id;
        if let Some(e) = &s.err { return div().p_4().text_sm().text_color(p.fg_dim).child(format!("Cannot open database: {e}")).into_any_element(); }
        if !s.loaded { return div().p_4().text_sm().text_color(p.fg_dim).child("Opening database...").into_any_element(); }
        let btn = move |bid: &'static str, label: &str, on: bool| small_btn(bid, label, on, p).px_2().border_1().border_color(p.border);

        // left: tables and views with row counts
        let tl = uniform_list(("sqlt", id as usize), s.tables.len(), cx.processor(move |this: &mut Nib, range: std::ops::Range<usize>, _w, cx| {
            let Some(s) = this.sql_ref(id) else { return vec![] };
            range.filter_map(|ix| {
                let tb = s.tables.get(ix)?;
                let on = s.sel == Some(ix);
                let count = match (&tb.kind, tb.rows) { (TableKind::View, _) => "view".to_string(), (_, Some(n)) if n >= nib_sqlite::COUNT_CAP => format!("{}+", group(n)), (_, Some(n)) => group(n), _ => String::new() };
                Some(h_flex().id(("sqlti", ix)).h(px(26.)).px_2().gap_2().items_center().cursor_pointer().text_xs().when(on, |d| d.bg(p.selection)).when(!on, |d| d.hover(|d| d.bg(p.hover)))
                    .tooltip(crate::tip(format!("{} - click to browse its rows", tb.name))).on_click(cx.listener(move |this, _, _, cx| this.sql_select(id, ix, cx)))
                    .child(div().flex_1().min_w_0().truncate().text_color(p.fg).child(tb.name.clone()))
                    .child(div().id(("sqlc", ix)).tooltip(crate::tip(if matches!(tb.kind, TableKind::View) { "This is a view (a saved query), not a table" } else { "Number of rows; N+ means counting stopped at its limit" })).flex_none().text_color(p.fg_dim).child(count)))
            }).collect::<Vec<_>>()
        })).size_full().track_scroll(&s.tlist);
        let left = v_flex().w(px(210.)).flex_none().h_full().border_r_1().border_color(p.border).bg(p.panel)
            .child(div().id("sq-tcount").tooltip(crate::tip("Tables and views in this database; click one to browse its rows")).px_2().py(px(6.)).text_xs().text_color(p.fg_dim).border_b_1().border_color(p.border).child(format!("{} table{}", s.tables.len(), if s.tables.len() == 1 { "" } else { "s" })))
            .child(div().relative().flex_1().min_h_0().child(tl).child(Scrollbar::vertical(&s.tlist)));

        // top bar of the main pane
        let tb = s.table();
        let shown = s.main.as_ref().map(|p| p.rows.len()).unwrap_or(0);
        let total = s.main.as_ref().and_then(|p| p.total);
        let label = if s.main_busy { "Loading...".to_string() } else { range_label(s.page_no, shown, total) };
        let can_next = has_next(s.page_no, shown, total);
        let bar = h_flex().flex_none().flex_wrap().gap_2().p_2().items_center().border_b_1().border_color(p.border)
            .child(div().id("sq-name").tooltip(crate::tip("The table or view being browsed")).text_sm().font_weight(FontWeight::BOLD).text_color(p.fg).child(tb.map(|t| t.name.clone()).unwrap_or_else(|| "No tables".into())))
            .child(div().id("sq-range").tooltip(crate::tip("Which rows are shown on this page, and how many the table has")).text_xs().text_color(p.fg_dim).child(label))
            .child(btn("sq-prev", "\u{25C0} Prev", false).tooltip(crate::tip("Show the previous page of rows")).opacity(if s.page_no > 0 { 1.0 } else { 0.4 }).on_click(cx.listener(move |this, _, _, cx| this.sql_page_step(id, false, cx))))
            .child(btn("sq-next", "Next \u{25B6}", false).tooltip(crate::tip("Show the next page of rows")).opacity(if can_next { 1.0 } else { 0.4 }).on_click(cx.listener(move |this, _, _, cx| this.sql_page_step(id, true, cx))))
            .child(btn("sq-schema", "Schema", s.schema).tooltip(crate::tip("Show the column names and types of this table instead of its rows")).on_click(cx.listener(move |this, _, _, cx| this.sql_toggle_schema(id, cx))))
            .child(btn("sq-ccell", "Copy cell", false).tooltip(crate::tip("Copy the value of the selected cell (click a cell first)")).opacity(if s.cell.is_some() { 1.0 } else { 0.4 }).on_click(cx.listener(move |this, _, _, cx| this.sql_copy(id, false, cx))))
            .child(btn("sq-crow", "Copy row", false).tooltip(crate::tip("Copy the selected row as tab-separated text (click a cell first)")).opacity(if s.cell.is_some() { 1.0 } else { 0.4 }).on_click(cx.listener(move |this, _, _, cx| this.sql_copy(id, true, cx))))
            .child(btn("sq-qtoggle", "Query", s.q_open).tooltip(crate::tip("Show or hide the SQL query panel (read-only queries)")).on_click(cx.listener(move |this, _, _, cx| { if let Some(s) = this.sql_by_id(id) { s.q_open ^= true; } cx.notify(); })));

        let main: AnyElement = if s.schema {
            let cols = tb.map(|t| t.columns.clone()).unwrap_or_default();
            div().id("sqlschema").flex_1().min_h_0().overflow_y_scroll().p_3().child(v_flex().gap_3()
                .child(v_flex().gap(px(2.)).children(cols.into_iter().map(|c| h_flex().gap_3().text_xs()
                    .child(div().w(px(200.)).text_color(p.fg).child(c.name))
                    .child(div().w(px(120.)).text_color(p.type_).child(if c.decl_type.is_empty() { "(any)".to_string() } else { c.decl_type }))
                    .child(div().text_color(p.keyword).child(if c.pk { "PRIMARY KEY" } else { "" })))))
                .child(div().p_3().rounded(px(theme::CTRL)).bg(p.hover).font_family(theme::mono_font()).text_xs().text_color(p.fg)
                    .children(s.create_sql.clone().unwrap_or_else(|| "Loading...".into()).lines().map(|l| div().whitespace_nowrap().child(expand(l))).collect::<Vec<_>>()))).into_any_element()
        } else if let Some(e) = &s.main_err {
            div().p_4().text_sm().text_color(p.error).child(e.clone()).into_any_element()
        } else if s.main.is_none() {
            div().p_4().text_sm().text_color(p.fg_dim).child(if s.main_busy { "Loading..." } else { "Select a table on the left" }).into_any_element()
        } else {
            self.sql_grid(id, Gid::Main, p, cx)
        };

        // query panel
        let qpanel = s.q_open.then(|| {
            let running = s.cancel.is_some();
            let (cl, cc) = s.q.line_col();
            let lines: Vec<String> = s.q.text.split('\n').map(|l| l.to_string()).collect();
            let first = cl.saturating_sub(4);
            let bar = |c: Hsla| div().w(px(1.)).h(px(15.)).flex_none().bg(c);
            let rows = lines.iter().enumerate().skip(first).take(5).map(|(n, l)| {
                let row = h_flex().h(px(18.)).flex_none().whitespace_nowrap();
                if s.q_focus && n == cl {
                    let b = l.char_indices().nth(cc).map(|x| x.0).unwrap_or(l.len());
                    row.child(l[..b].to_string()).child(bar(p.fg)).child(l[b..].to_string())
                } else { row.child(if l.is_empty() { " ".to_string() } else { l.clone() }) }
            }).collect::<Vec<_>>();
            let input = div().id("sql-in").h(px(98.)).flex_none().p_2().overflow_hidden().rounded(px(theme::CTRL)).bg(p.editor).border_1().border_color(if s.q_focus { p.accent } else { p.border })
                .font_family(theme::mono_font()).text_size(px(13.)).text_color(p.fg).cursor_text().tooltip(crate::tip("Type a read-only SQL query, e.g. SELECT * FROM table_name LIMIT 100; Ctrl+Enter runs it"))
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| { this.find_active = false; this.tree_focus = false; if let Some(s) = this.sql_by_id(id) { s.q_focus = true; s.q.cur = s.q.text.chars().count(); } cx.stop_propagation(); cx.notify(); }))
                .child(if s.q.text.is_empty() && !s.q_focus { div().text_color(p.fg_dim).child("SELECT * FROM table_name LIMIT 100   (read-only; Ctrl+Enter to run)").into_any_element() } else { v_flex().children(rows).into_any_element() });
            let note: AnyElement = match (&s.qerr, &s.qnote) {
                (Some(e), _) => div().id("sq-note").tooltip(crate::tip(e.clone())).flex_1().min_w_0().truncate().text_xs().text_color(p.error).child(e.clone()).into_any_element(),
                (None, Some(n)) => div().id("sq-note").tooltip(crate::tip(n.clone())).flex_1().min_w_0().truncate().text_xs().text_color(p.fg_dim).child(n.clone()).into_any_element(),
                _ => div().flex_1().into_any_element(),
            };
            let result: AnyElement = if s.qres.is_some() { self.sql_grid(id, Gid::Query, p, cx) } else { div().flex_1().into_any_element() };
            let ph = (self.vp_h * 0.42).clamp(220.0, 360.0);
            v_flex().flex_none().h(px(ph)).gap_2().p_2().border_t_1().border_color(p.border).bg(p.panel)
                .child(h_flex().gap_2().items_center()
                    .child(div().id("sq-title").tooltip(crate::tip("SQL query panel: results appear below the box")).text_xs().font_weight(FontWeight::BOLD).text_color(p.fg_dim).child("QUERY"))
                    .child(small_btn("sq-run", if running { "Running..." } else { "Run (Ctrl+Enter)" }, !running, p).tooltip(crate::tip("Run the query in the box (read-only; Ctrl+Enter)")).px_2().opacity(if running { 0.5 } else { 1.0 }).on_click(cx.listener(move |this, _, _, cx| this.sql_run(id, cx))))
                    .children(running.then(|| btn("sq-cancel", "Cancel", false).tooltip(crate::tip("Stop the running query")).on_click(cx.listener(move |this, _, _, cx| this.sql_cancel(id, cx)))))
                    .child(note))
                .child(input)
                .child(result)
        });
        let right = v_flex().flex_1().min_w_0().h_full().child(bar).child(div().flex_1().min_h_0().flex().flex_col().child(main)).children(qpanel);
        h_flex().flex_1().min_h_0().child(left).child(right).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn sort_cycles() {
        let a = next_order(&None, "x");
        assert_eq!(a, Some(("x".into(), true)));
        let b = next_order(&a, "x");
        assert_eq!(b, Some(("x".into(), false)));
        assert_eq!(next_order(&b, "x"), None);
        assert_eq!(next_order(&b, "y"), Some(("y".into(), true)));
    }

    #[test]
    fn cell_formats() {
        assert_eq!(cell_text(&SCell::Null), "NULL");
        assert_eq!(cell_text(&SCell::Blob { len: 12, preview_hex: String::new() }), "<blob 12 bytes>");
        assert_eq!(cell_text(&SCell::Text("a\nb\tc".into())), "a b c");
        let long = SCell::Text("x".repeat(1000));
        assert!(cell_text(&long).ends_with("...") && cell_text(&long).len() < 310);
        assert_eq!(copy_cell(&long).len(), 1000);
        assert_eq!(copy_row(&[SCell::Int(1), SCell::Text("a\tb".into()), SCell::Null, SCell::Real(1.5)]), "1\ta b\tNULL\t1.5");
    }

    #[test]
    fn widths_clamped() {
        let cols = vec!["id".to_string(), "a_very_long_column_name_for_the_table".to_string()];
        let rows = vec![vec![SCell::Int(1), SCell::Text("x".repeat(500))]];
        let w = auto_widths(&cols, &rows, 7.0);
        assert_eq!(w[0], 64.0);
        assert!(w[1] > 300.0 && w[1] <= 380.0);
        assert!(auto_widths(&[], &[], 7.0).is_empty());
    }

    #[test]
    fn paging_labels() {
        assert_eq!(range_label(0, 200, Some(1234)), "Rows 1-200 of 1,234");
        assert_eq!(range_label(1, 5, Some(205)), "Rows 201-205 of 205");
        assert_eq!(range_label(0, 0, Some(0)), "No rows");
        assert!(range_label(0, 200, Some(nib_sqlite::COUNT_CAP)).contains("at least"));
        assert!(has_next(0, 200, Some(1234)));
        assert!(!has_next(1, 5, Some(205)));
        assert!(!has_next(0, 200, Some(200)));
        assert!(has_next(0, 200, None));
        assert!(!has_next(0, 3, None));
        assert_eq!(group(1234567), "1,234,567");
        assert_eq!(group(12), "12");
    }

    #[test]
    fn literals_escape_quotes() {
        assert_eq!(sql_lit("it's"), "'it''s'");
    }

    #[test]
    fn multi_input_edits() {
        let mut m = MultiInput::default();
        for c in "SELECT 1".chars() { m.key("x", Some(&c.to_string())); }
        m.key("enter", None);
        m.insert("FROM t");
        assert_eq!(m.text, "SELECT 1\nFROM t");
        assert_eq!(m.line_col(), (1, 6));
        m.key("up", None);
        assert_eq!(m.line_col(), (0, 6));
        m.key("end", None);
        assert_eq!(m.line_col(), (0, 8));
        m.key("down", None);
        assert_eq!(m.line_col(), (1, 6));
        m.key("home", None);
        assert_eq!(m.line_col(), (1, 0));
        m.key("backspace", None);
        assert_eq!(m.text, "SELECT 1FROM t");
        m.key("delete", None);
        assert_eq!(m.text, "SELECT 1ROM t");
        m.set("a\r\nb");
        assert_eq!(m.text, "a\nb");
        assert!(!m.key("f5", None));
        assert!(m.key("é", Some("é")));
    }
}
