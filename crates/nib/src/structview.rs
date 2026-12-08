//! Structured file preview: CSV / TSV as a virtualised grid, JSON / JSONC / JSONL / YAML / TOML as a collapsible tree.
//! Parsing runs on the background executor (debounced, cached per buffer version, stale results dropped); every file over 5 MB is refused.
use std::{cmp::Ordering, collections::{HashMap, HashSet}, ops::Range, path::Path};

use nib_md::{CsvOpts, Kind, ParseError, Structured, Table, Tree};

use super::*;
use crate::views::{PMode, View};

pub const MAX_BYTES: usize = 5 * 1024 * 1024;
/// Children rendered per container before a "Show N more" row.
pub const KIDS: usize = 1000;
const NONE: u32 = u32::MAX;
const ROW_H: f32 = 24.0;
const HEAD_H: f32 = 28.0;
const NUM_W: f32 = 56.0;
const TREE_H: f32 = 22.0;
const SYNC_ROWS: usize = 20_000;

// ---------------- pure helpers (unit tested) ----------------

/// The structured kind of a file (mermaid is handled elsewhere).
pub fn kind(path: &Path) -> Option<Structured> {
    match nib_md::detect_kind(path) { Some(Structured::Mermaid) | None => None, k => k }
}

pub fn is_table(k: Structured) -> bool { matches!(k, Structured::Csv | Structured::Tsv) }

/// CSV / TSV open in Preview unless large (> 2 MB); everything else opens as Source.
pub fn default_mode(path: &Path, size: u64) -> PMode {
    match kind(path) { Some(k) if is_table(k) && size <= 2 * 1024 * 1024 => PMode::Preview, _ => PMode::Source }
}

pub fn kind_label(k: Structured) -> &'static str {
    match k { Structured::Csv => "CSV", Structured::Tsv => "TSV", Structured::Json => "JSON", Structured::Jsonc => "JSONC", Structured::JsonLines => "JSON Lines", Structured::Yaml => "YAML", Structured::Toml => "TOML", Structured::Mermaid => "Mermaid" }
}

pub fn delim_name(d: u8) -> &'static str { match d { b',' => "comma", b';' => "semicolon", b'\t' => "tab", b'|' => "pipe", _ => "custom" } }

// ----- table -----

#[derive(Debug, Clone, PartialEq)]
pub enum SortKey { Empty, Num(f64), Txt(String) }

/// Numbers parse (`-12`, `3.5`, `1e3`); anything else is text; empty cells sort last.
pub fn sort_key(s: &str) -> SortKey {
    let t = s.trim();
    if t.is_empty() { return SortKey::Empty; }
    if t.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '-' | '+' | '.')) {
        if let Ok(n) = t.replace(',', "").parse::<f64>() { if n.is_finite() { return SortKey::Num(n); } }
    }
    SortKey::Txt(t.to_lowercase())
}

/// Numbers before text, numbers by value, text case-insensitively.
pub fn cmp_keys(a: &SortKey, b: &SortKey) -> Ordering {
    match (a, b) {
        (SortKey::Num(x), SortKey::Num(y)) => x.partial_cmp(y).unwrap_or(Ordering::Equal),
        (SortKey::Num(_), SortKey::Txt(_)) => Ordering::Less,
        (SortKey::Txt(_), SortKey::Num(_)) => Ordering::Greater,
        (SortKey::Txt(x), SortKey::Txt(y)) => x.cmp(y),
        _ => Ordering::Equal,
    }
}

/// `h.to_lowercase().contains(ql)` for an already lower-case `ql`, without allocating when `h` is ASCII.
fn ci_contains(h: &str, ql: &str) -> bool {
    if !h.is_ascii() { return h.to_lowercase().contains(ql); }
    if !ql.is_ascii() { return false; }
    let (h, q) = (h.as_bytes(), ql.as_bytes());
    q.is_empty() || (q.len() <= h.len() && h.windows(q.len()).any(|w| w.eq_ignore_ascii_case(q)))
}

/// Row indices to show: rows containing `filter` (case-insensitive, any cell), stably sorted by column (empty cells always last).
pub fn derive_order(t: &Table, sort: Option<(usize, bool)>, filter: &str) -> Vec<u32> {
    let q = filter.to_lowercase();
    let mut idx: Vec<u32> = (0..t.rows.len() as u32).filter(|&i| q.is_empty() || t.rows[i as usize].iter().any(|c| ci_contains(c, &q))).collect();
    if let Some((col, asc)) = sort {
        let keys: Vec<SortKey> = idx.iter().map(|&i| t.rows[i as usize].get(col).map(|s| sort_key(s)).unwrap_or(SortKey::Empty)).collect();
        let mut pos: Vec<usize> = (0..idx.len()).collect();
        pos.sort_by(|&a, &b| match (&keys[a], &keys[b]) {
            (SortKey::Empty, SortKey::Empty) => Ordering::Equal,
            (SortKey::Empty, _) => Ordering::Greater,
            (_, SortKey::Empty) => Ordering::Less,
            (x, y) => if asc { cmp_keys(x, y) } else { cmp_keys(y, x) },
        });
        idx = pos.into_iter().map(|p| idx[p]).collect();
    }
    idx
}

/// Click on a header: none -> ascending -> descending -> none.
pub fn next_sort(cur: Option<(usize, bool)>, col: usize) -> Option<(usize, bool)> {
    match cur { Some((c, true)) if c == col => Some((col, false)), Some((c, false)) if c == col => None, _ => Some((col, true)) }
}

pub fn header_label(t: &Table, c: usize) -> String { t.headers.as_ref().and_then(|h| h.get(c)).cloned().unwrap_or_else(|| format!("Col {}", c + 1)) }

/// Column widths in px from the header and a sample of rows.
pub fn col_widths(t: &Table, cw: f32) -> Vec<f32> {
    (0..t.cols).map(|c| {
        let mut n = header_label(t, c).chars().count() + 3;
        for r in t.rows.iter().take(200) { if let Some(s) = r.get(c) { n = n.max(s.chars().take(60).count()); } }
        (n as f32 * cw + 20.0).clamp(60.0, 360.0)
    }).collect()
}

/// Columns intersecting the horizontal viewport: (first, last exclusive, x of first). Keeps very wide tables cheap.
pub fn col_window(widths: &[f32], scroll_x: f32, view_w: f32) -> (usize, usize, f32) {
    let (lo, hi) = (scroll_x - 300.0, scroll_x + view_w + 300.0);
    let (mut x, mut first, mut x0, mut last) = (0.0f32, None, 0.0f32, widths.len());
    for (i, w) in widths.iter().enumerate() {
        if first.is_none() && x + w > lo { first = Some(i); x0 = x; }
        if x > hi { last = i; break; }
        x += w;
    }
    (first.unwrap_or(0), last, if first.is_some() { x0 } else { 0.0 })
}

pub fn row_tsv(row: &[String]) -> String { row.iter().map(|c| c.replace(['\t', '\n', '\r'], " ")).collect::<Vec<_>>().join("\t") }

/// One-line text of a cell, capped.
pub fn cell_line(s: &str) -> String {
    let one: String = s.chars().take(300).map(|c| if matches!(c, '\n' | '\r' | '\t') { ' ' } else { c }).collect();
    if s.chars().count() > 300 { format!("{one}...") } else { one }
}

// ----- tree -----

pub struct ANode { pub key: Option<String>, pub kind: Kind, pub preview: String, pub len: usize, pub path: String, pub depth: u16, pub parent: u32, pub end: u32, pub nkids: u32 }

/// A parsed tree flattened in pre-order (`end` = one past the last descendant, so subtrees are index ranges).
pub struct Arena { pub nodes: Vec<ANode>, pub truncated: bool, pub error: Option<ParseError> }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VRow { Node(u32), /** container, hidden children left */ More(u32, usize) }

impl Arena {
    pub fn build(tree: Tree) -> Arena {
        let Tree { root, truncated, error } = tree;
        let mut nodes: Vec<ANode> = vec![];
        let mut stack = vec![(root, 0u16, NONE)];
        while let Some((mut n, depth, parent)) = stack.pop() {
            let i = nodes.len() as u32;
            let kids = std::mem::take(&mut n.children);
            if parent != NONE { nodes[parent as usize].nkids += 1; }
            nodes.push(ANode { key: n.key, kind: n.kind, preview: n.preview, len: n.len, path: n.path, depth, parent, end: i + 1, nkids: 0 });
            for k in kids.into_iter().rev() { stack.push((k, depth + 1, i)); }
        }
        for i in (0..nodes.len()).rev() {
            let (p, e) = (nodes[i].parent, nodes[i].end);
            if p != NONE && nodes[p as usize].end < e { nodes[p as usize].end = e; }
        }
        Arena { nodes, truncated, error }
    }

    pub fn is_container(&self, i: u32) -> bool { matches!(self.nodes[i as usize].kind, Kind::Array | Kind::Object) }
    pub fn expandable(&self, i: u32) -> bool { self.is_container(i) && self.nodes[i as usize].nkids > 0 }

    pub fn kids(&self, i: u32) -> Vec<u32> {
        let (mut c, end) = (i + 1, self.nodes[i as usize].end);
        let mut v = vec![];
        while c < end { v.push(c); c = self.nodes[c as usize].end; }
        v
    }

    /// Display key: object key, array index, or "root".
    pub fn label(&self, i: u32) -> String {
        let n = &self.nodes[i as usize];
        if let Some(k) = &n.key { return k.clone(); }
        if n.parent == NONE { return "root".into(); }
        n.path.rsplit('/').next().unwrap_or("").replace("~1", "/").replace("~0", "~")
    }

    /// Ordinal of child `c` among its parent's children.
    fn ordinal(&self, c: u32) -> usize {
        let p = self.nodes[c as usize].parent;
        let (mut x, mut k) = (p + 1, 0);
        while x < c { x = self.nodes[x as usize].end; k += 1; }
        k
    }
}

pub fn type_badge(k: Kind) -> &'static str { match k { Kind::Null => "null", Kind::Bool => "bool", Kind::Num => "num", Kind::Str => "str", Kind::Array => "arr", Kind::Object => "obj" } }

/// Default expansion: containers shallower than `level` are open (the root counts as depth 0).
pub fn open_to_level(a: &Arena, level: usize) -> Vec<bool> { a.nodes.iter().enumerate().map(|(i, n)| a.expandable(i as u32) && (n.depth as usize) < level).collect() }

/// Visible rows in order; containers with more than `KIDS + extra` children get a trailing "show more" row.
pub fn visible(a: &Arena, open: &[bool], extra: &HashMap<u32, usize>) -> Vec<VRow> {
    let n = a.nodes.len();
    let mut rows = vec![];
    let mut frames: Vec<(usize, u32, usize)> = vec![]; // (cutoff index, container, hidden children)
    let mut i = 0usize;
    loop {
        while let Some(&(cut, c, rem)) = frames.last() {
            if cut != i { break; }
            rows.push(VRow::More(c, rem));
            frames.pop();
            i = a.nodes[c as usize].end as usize;
        }
        if i >= n { break; }
        rows.push(VRow::Node(i as u32));
        if open.get(i).copied().unwrap_or(false) && a.nodes[i].nkids > 0 {
            let nk = a.nodes[i].nkids as usize;
            let shown = KIDS + extra.get(&(i as u32)).copied().unwrap_or(0);
            if nk > shown {
                let mut c = i + 1;
                for _ in 0..shown { c = a.nodes[c].end as usize; }
                frames.push((c, i as u32, nk - shown));
            }
            i += 1;
        } else {
            i = a.nodes[i].end as usize;
        }
    }
    rows
}

/// Make node `i` visible: open every ancestor and widen "show more" windows that hide it.
pub fn reveal(a: &Arena, open: &mut [bool], extra: &mut HashMap<u32, usize>, i: u32) {
    let mut c = i;
    while a.nodes[c as usize].parent != NONE {
        let p = a.nodes[c as usize].parent;
        open[p as usize] = true;
        let ord = a.ordinal(c);
        if ord >= KIDS { let e = extra.entry(p).or_insert(0); *e = (*e).max(ord + 1 - KIDS); }
        c = p;
    }
}

/// Case-insensitive match of a query (already lowercased) against key or scalar text.
pub fn node_matches(n: &ANode, ql: &str) -> bool {
    if ql.is_empty() { return false; }
    n.key.as_deref().is_some_and(|k| ci_contains(k, ql)) || (!matches!(n.kind, Kind::Array | Kind::Object) && ci_contains(&n.preview, ql))
}

/// Matching nodes in document order (capped).
pub fn search(a: &Arena, q: &str, cap: usize) -> Vec<u32> {
    let ql = q.to_lowercase();
    if ql.is_empty() { return vec![]; }
    let mut v = vec![];
    for (i, n) in a.nodes.iter().enumerate() { if node_matches(n, &ql) { v.push(i as u32); if v.len() >= cap { break; } } }
    v
}

/// Value of a node as JSON text (pretty, 2 spaces). Scalars of the original format become JSON scalars.
pub fn to_json(a: &Arena, i: u32) -> String {
    let mut out = String::new();
    write_json(a, i, 0, &mut out);
    out
}

fn jstr(s: &str) -> String { serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into()) }

fn write_json(a: &Arena, i: u32, ind: usize, out: &mut String) {
    let n = &a.nodes[i as usize];
    match n.kind {
        Kind::Null => out.push_str("null"),
        Kind::Bool => out.push_str(if n.preview == "true" { "true" } else { "false" }),
        Kind::Num => { if n.preview.parse::<f64>().is_ok_and(|f| f.is_finite()) && n.preview.starts_with(|c: char| c.is_ascii_digit() || c == '-') { out.push_str(&n.preview) } else { out.push_str(&jstr(&n.preview)) } }
        Kind::Str => out.push_str(&jstr(&n.preview)),
        Kind::Array | Kind::Object => {
            let kids = a.kids(i);
            let (open, close) = if n.kind == Kind::Array { ('[', ']') } else { ('{', '}') };
            if kids.is_empty() { out.push(open); out.push(close); return; }
            out.push(open);
            for (k, c) in kids.iter().enumerate() {
                out.push_str(if k == 0 { "\n" } else { ",\n" });
                out.push_str(&"  ".repeat(ind + 1));
                if n.kind == Kind::Object { out.push_str(&jstr(a.nodes[*c as usize].key.as_deref().unwrap_or(""))); out.push_str(": "); }
                write_json(a, *c, ind + 1, out);
            }
            out.push('\n');
            out.push_str(&"  ".repeat(ind));
            out.push(close);
        }
    }
}

/// Text copied for a node: the scalar itself, or its JSON for containers.
pub fn copy_value(a: &Arena, i: u32) -> String { if a.is_container(i) { to_json(a, i) } else { a.nodes[i as usize].preview.clone() } }

/// Value text of a row (one line, capped).
pub fn value_text(n: &ANode) -> String {
    match n.kind {
        Kind::Array => format!("[{}]", n.len),
        Kind::Object => format!("{{{}}}", n.len),
        Kind::Str => format!("\"{}\"", cell_line(&n.preview.replace('\n', "\u{21B5}")).chars().take(200).collect::<String>()),
        _ => n.preview.clone(),
    }
}

// ---------------- state ----------------

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum Focus { #[default] None, Filter, Search }

pub struct TableSt {
    pub t: Arc<Table>,
    pub order: Arc<Vec<u32>>,
    pub widths: Vec<f32>,
    pub manual: bool,
    pub sort: Option<(usize, bool)>,
    /// (data row, column)
    pub sel: Option<(u32, usize)>,
    pub vs: UniformListScrollHandle,
    pub hs: ScrollHandle,
    pub gen: u64,
}

pub struct TreeSt {
    pub a: Arc<Arena>,
    pub open: Vec<bool>,
    pub extra: HashMap<u32, usize>,
    pub rows: Vec<VRow>,
    pub sel: Option<u32>,
    pub vs: UniformListScrollHandle,
}

pub enum Body { Loading, Refused(String), Table(TableSt), Tree(TreeSt) }

pub struct SvState {
    /// Buffer version the body was parsed from (u64::MAX = never).
    pub ver: u64,
    pub pending: Option<u64>,
    pub body: Body,
    pub delim: Option<u8>,
    pub header: Option<bool>,
    pub filter: LineInput,
    pub search: LineInput,
    pub search_open: bool,
    pub matches: Vec<u32>,
    pub cur: usize,
    pub focus: Focus,
    pub menu: Option<(Point<Pixels>, u32)>,
    /// column resize: (column, start x, start width)
    pub drag: Option<(usize, f32, f32)>,
}

impl Default for SvState {
    fn default() -> Self {
        SvState { ver: u64::MAX, pending: None, body: Body::Loading, delim: None, header: None, filter: LineInput::default(), search: LineInput::default(), search_open: false, matches: vec![], cur: 0, focus: Focus::None, menu: None, drag: None }
    }
}

enum Parsed { Table(Table), Tree(Arena), Refused(String) }

fn buf_ver(b: &Buf) -> u64 { match b { Buf::Edit(e) => e.version + 1, _ => 0 } }

/// New text tab: CSV/TSV start in Preview (unless large).
pub fn init_tab(t: &mut Tab) {
    if kind(&t.path).is_some() && matches!(t.x.view, View::Text) {
        let size = std::fs::metadata(&t.path).map(|m| m.len()).unwrap_or(0);
        t.x.pmode = default_mode(&t.path, size);
    }
}

/// Does this tab show the structured toolbar?
pub fn applies(t: &Tab) -> bool { t.diff.is_none() && matches!(t.x.view, View::Text) && !matches!(t.buf, Buf::Err(_)) && kind(&t.path).is_some() }

impl Nib {
    fn sv_ref(&self, id: u64) -> Option<&SvState> { self.tabs.iter().find(|t| t.id == id).map(|t| &t.x.sv) }
    pub(crate) fn sv_mut(&mut self, id: u64) -> Option<&mut SvState> { self.tabs.iter_mut().find(|t| t.id == id).map(|t| &mut t.x.sv) }

    /// Called every frame: start a (debounced) parse for each visible structured tab whose text changed.
    pub(crate) fn sv_tick_all(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<u64> = self.panes.groups.iter().filter_map(|g| g.active).collect();
        for id in ids { self.sv_tick(id, cx); }
    }

    fn sv_tick(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(ix) = self.tab_ix(id) else { return };
        let t = &mut self.tabs[ix];
        let Some(k) = kind(&t.path).filter(|_| applies(t)) else { return };
        if t.x.pmode == PMode::Source { return; }
        let ver = buf_ver(&t.buf);
        if t.x.sv.ver == ver || t.x.sv.pending == Some(ver) { return; }
        t.x.sv.pending = Some(ver);
        let first = matches!(t.x.sv.body, Body::Loading);
        let (delim, header) = (t.x.sv.delim.or(if k == Structured::Tsv { Some(b'\t') } else { None }), t.x.sv.header);
        cx.spawn(async move |this, cx| {
            if !first { cx.background_executor().timer(std::time::Duration::from_millis(250)).await; }
            let Some((snap, v)) = this.update(cx, |t, _| t.tab_ix(id).and_then(|i| t.tabs[i].buf.snap().map(|s| (s, buf_ver(&t.tabs[i].buf))))).ok().flatten() else { return };
            let parsed = cx.background_spawn(async move {
                let (size, text) = match snap {
                    Snap::Rope(r) => (r.len_bytes(), None::<String>.or_else(|| if r.len_bytes() <= MAX_BYTES { Some(r.to_string()) } else { None })),
                    Snap::Map(d) => { let b = d.bytes(); (b.len(), if b.len() <= MAX_BYTES { Some(String::from_utf8_lossy(b).into_owned()) } else { None }) }
                };
                let Some(text) = text else { return Parsed::Refused(format!("Preview refused: the file is {} (limit 5 MB). Use Source to read it.", fmt_size(size as u64))) };
                if is_table(k) { Parsed::Table(nib_md::parse_csv(&text, &CsvOpts { delim, has_header: header })) }
                else { match nib_md::parse_tree(k, &text) { Some(t) => Parsed::Tree(Arena::build(t)), None => Parsed::Refused("No preview for this file type".into()) } }
            }).await;
            this.update(cx, |t, cx| {
                let Some(i) = t.tab_ix(id) else { return };
                if buf_ver(&t.tabs[i].buf) != v { t.tabs[i].x.sv.pending = None; cx.notify(); return; }
                let cw = 7.0;
                let sv = &mut t.tabs[i].x.sv;
                sv.ver = v;
                sv.pending = None;
                sv.menu = None;
                match parsed {
                    Parsed::Refused(m) => sv.body = Body::Refused(m),
                    Parsed::Table(tb) => {
                        let (old_w, old_sort, old_sel, old_manual) = match &sv.body { Body::Table(o) => (o.widths.clone(), o.sort, o.sel, o.manual), _ => (vec![], None, None, false) };
                        let widths = if old_manual && old_w.len() == tb.cols { old_w } else { col_widths(&tb, cw) };
                        let sort = old_sort.filter(|s| s.0 < tb.cols);
                        let order = Arc::new(if tb.rows.len() <= SYNC_ROWS { derive_order(&tb, sort, &sv.filter.text) } else { (0..tb.rows.len() as u32).collect() });
                        let big = tb.rows.len() > SYNC_ROWS && (sort.is_some() || !sv.filter.text.is_empty());
                        let (vs, hs, gen) = match &sv.body { Body::Table(o) => (o.vs.clone(), o.hs.clone(), o.gen), _ => (UniformListScrollHandle::new(), ScrollHandle::new(), 0) };
                        sv.body = Body::Table(TableSt { t: Arc::new(tb), order, widths, manual: old_manual, sort, sel: old_sel, vs, hs, gen });
                        if big { t.sv_derive(id, cx); }
                    }
                    Parsed::Tree(a) => {
                        let (open, extra, selp, vs) = match &sv.body {
                            Body::Tree(o) => {
                                let set: HashSet<&str> = o.a.nodes.iter().enumerate().filter(|(i, _)| o.open[*i]).map(|(_, n)| n.path.as_str()).collect();
                                let open: Vec<bool> = a.nodes.iter().enumerate().map(|(i, n)| a.expandable(i as u32) && set.contains(n.path.as_str())).collect();
                                let selp = o.sel.map(|s| o.a.nodes[s as usize].path.clone());
                                (Some(open), HashMap::new(), selp, o.vs.clone())
                            }
                            _ => (None, HashMap::new(), None, UniformListScrollHandle::new()),
                        };
                        let open = open.unwrap_or_else(|| open_to_level(&a, 2));
                        let sel = selp.and_then(|p| a.nodes.iter().position(|n| n.path == p)).map(|x| x as u32);
                        let rows = visible(&a, &open, &extra);
                        sv.body = Body::Tree(TreeSt { a: Arc::new(a), open, extra, rows, sel, vs });
                        t.sv_research(id);
                    }
                }
                cx.notify();
            }).ok();
        }).detach();
    }

    /// Recompute the table's sort / filter (background for big tables).
    pub(crate) fn sv_derive(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(sv) = self.sv_mut(id) else { return };
        let filter = sv.filter.text.clone();
        let Body::Table(ts) = &mut sv.body else { return };
        ts.gen += 1;
        let (gen, tb, sort) = (ts.gen, ts.t.clone(), ts.sort);
        if tb.rows.len() <= SYNC_ROWS { ts.order = Arc::new(derive_order(&tb, sort, &filter)); cx.notify(); return; }
        cx.spawn(async move |this, cx| {
            let order = cx.background_spawn(async move { derive_order(&tb, sort, &filter) }).await;
            this.update(cx, |t, cx| {
                if let Some(Body::Table(ts)) = t.sv_mut(id).map(|s| &mut s.body) { if ts.gen == gen { ts.order = Arc::new(order); cx.notify(); } }
            }).ok();
        }).detach();
    }

    /// Force a re-parse (delimiter / header option changed).
    fn sv_reparse(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(sv) = self.sv_mut(id) { sv.ver = u64::MAX; sv.pending = None; }
        cx.notify();
    }

    pub(crate) fn sv_set_mode(&mut self, id: u64, m: PMode, cx: &mut Context<Self>) {
        if let Some(i) = self.tab_ix(id) { self.tabs[i].x.pmode = m; self.tabs[i].x.sv.focus = Focus::None; self.tabs[i].x.sv.menu = None; }
        cx.notify();
    }

    fn sv_sort(&mut self, id: u64, col: usize, cx: &mut Context<Self>) {
        if let Some(Body::Table(ts)) = self.sv_mut(id).map(|s| &mut s.body) { ts.sort = next_sort(ts.sort, col); }
        self.sv_derive(id, cx);
    }

    fn sv_pick(&mut self, id: u64, row: u32, col: usize, cx: &mut Context<Self>) {
        self.tree_focus = false;
        if let Some(Body::Table(ts)) = self.sv_mut(id).map(|s| &mut s.body) { ts.sel = Some((row, col)); }
        cx.notify();
    }

    /// Copy the selected cell (or its row as TSV).
    pub(crate) fn sv_copy(&mut self, id: u64, row: bool, cx: &mut Context<Self>) {
        let Some(sv) = self.sv_ref(id) else { return };
        let text = match &sv.body {
            Body::Table(ts) => ts.sel.and_then(|(r, c)| ts.t.rows.get(r as usize).map(|rw| if row { row_tsv(rw) } else { rw.get(c).cloned().unwrap_or_default() })),
            Body::Tree(tr) => tr.sel.map(|s| copy_value(&tr.a, s)),
            _ => None,
        };
        if let Some(t) = text { cx.write_to_clipboard(ClipboardItem::new_string(t)); }
    }

    fn sv_toggle(&mut self, id: u64, node: u32) {
        let Some(sv) = self.sv_mut(id) else { return };
        let Body::Tree(tr) = &mut sv.body else { return };
        if !tr.a.expandable(node) { return; }
        tr.open[node as usize] ^= true;
        tr.rows = visible(&tr.a, &tr.open, &tr.extra);
    }

    fn sv_expand(&mut self, id: u64, level: Option<usize>, cx: &mut Context<Self>) {
        if let Some(sv) = self.sv_mut(id) {
            if let Body::Tree(tr) = &mut sv.body {
                tr.open = match level { Some(l) => open_to_level(&tr.a, l), None => (0..tr.a.nodes.len()).map(|i| tr.a.expandable(i as u32)).collect() };
                tr.extra.clear();
                tr.rows = visible(&tr.a, &tr.open, &tr.extra);
                if let Some(s) = tr.sel { let mut s2 = s; while !tr.rows.contains(&VRow::Node(s2)) && tr.a.nodes[s2 as usize].parent != NONE { s2 = tr.a.nodes[s2 as usize].parent; } tr.sel = Some(s2); }
            }
        }
        cx.notify();
    }

    fn sv_show_more(&mut self, id: u64, c: u32, cx: &mut Context<Self>) {
        if let Some(Body::Tree(tr)) = self.sv_mut(id).map(|s| &mut s.body) {
            let nk = tr.a.nodes[c as usize].nkids as usize;
            tr.extra.insert(c, nk);
            tr.rows = visible(&tr.a, &tr.open, &tr.extra);
        }
        cx.notify();
    }

    /// Recompute search matches for the current query.
    fn sv_research(&mut self, id: u64) {
        let Some(sv) = self.sv_mut(id) else { return };
        let q = sv.search.text.clone();
        if let Body::Tree(tr) = &sv.body { sv.matches = search(&tr.a, &q, 20_000); } else { sv.matches.clear(); }
        sv.cur = sv.cur.min(sv.matches.len().saturating_sub(1));
    }

    fn sv_select_node(&mut self, id: u64, node: u32, cx: &mut Context<Self>) {
        if let Some(Body::Tree(tr)) = self.sv_mut(id).map(|s| &mut s.body) {
            reveal(&tr.a, &mut tr.open, &mut tr.extra, node);
            tr.rows = visible(&tr.a, &tr.open, &tr.extra);
            tr.sel = Some(node);
            if let Some(r) = tr.rows.iter().position(|x| *x == VRow::Node(node)) { tr.vs.scroll_to_item_strict(r, ScrollStrategy::Center); }
        }
        cx.notify();
    }

    /// Jump to the next / previous search match (auto-expands to it).
    fn sv_step(&mut self, id: u64, fwd: bool, cx: &mut Context<Self>) {
        let Some(sv) = self.sv_mut(id) else { return };
        if sv.matches.is_empty() { return; }
        let n = sv.matches.len();
        if sv.focus == Focus::Search && sv.cur == usize::MAX { sv.cur = 0; } else { sv.cur = if fwd { (sv.cur + 1) % n } else { (sv.cur + n - 1) % n }; }
        let node = sv.matches[sv.cur];
        self.sv_select_node(id, node, cx);
    }

    fn sv_goto_match(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(sv) = self.sv_mut(id) else { return };
        if let Some(&node) = sv.matches.get(sv.cur) { self.sv_select_node(id, node, cx); }
    }

    /// Error banner: switch to Source and jump to line:col.
    fn sv_goto_source(&mut self, id: u64, line: usize, col: usize, cx: &mut Context<Self>) {
        let Some(i) = self.tab_ix(id) else { return };
        self.tabs[i].x.pmode = PMode::Source;
        self.activate(i, cx);
        if let Some(t) = self.tabs.get_mut(i) {
            let ix = line.saturating_sub(1).min(t.buf.line_count().saturating_sub(1));
            let c = col.saturating_sub(1).min(t.buf.line_len(ix));
            t.scroll.scroll_to_item_strict(ix, ScrollStrategy::Center);
            t.sel = Sel::at(Pos { line: ix, col: c });
        }
        cx.notify();
    }

    fn sv_menu_open(&mut self, id: u64, at: Point<Pixels>, node: u32, cx: &mut Context<Self>) {
        self.menu = None; self.col_menu = None; self.tmenu = None; self.lang_menu = None; self.pui.menu = None;
        if let Some(sv) = self.sv_mut(id) { sv.menu = Some((at, node)); if let Body::Tree(tr) = &mut sv.body { tr.sel = Some(node); } sv.focus = Focus::None; }
        cx.notify();
    }

    /// A click anywhere else: close the row menu and leave the input boxes.
    pub(crate) fn sv_blur(&mut self) {
        if let Some(t) = self.tabs.get_mut(self.active) { t.x.sv.focus = Focus::None; t.x.sv.menu = None; }
    }

    /// Column-resize drag; true while it consumes the move.
    pub(crate) fn sv_mouse(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) -> bool {
        let pressed = ev.pressed_button == Some(MouseButton::Left);
        for t in self.tabs.iter_mut() {
            let Some((c, x0, w0)) = t.x.sv.drag else { continue };
            if !pressed { t.x.sv.drag = None; return false; }
            if let Body::Table(ts) = &mut t.x.sv.body { if let Some(w) = ts.widths.get_mut(c) { *w = (w0 + f32::from(ev.position.x) - x0).clamp(40.0, 1200.0); ts.manual = true; } }
            cx.notify();
            return true;
        }
        false
    }

    pub(crate) fn sv_drag_end(&mut self) { for t in self.tabs.iter_mut() { t.x.sv.drag = None; } }

    /// Keys for the active structured tab; true when consumed (Preview mode, or an input box has focus in Split).
    pub(crate) fn sv_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let Some(t) = self.tabs.get(self.active) else { return false };
        if !applies(t) || self.dialog.is_some() { return false; }
        let (id, mode, focus) = (t.id, t.x.pmode, t.x.sv.focus);
        let tbl = matches!(t.x.sv.body, Body::Table(_));
        if mode == PMode::Source || (mode == PMode::Split && focus == Focus::None) { return false; }
        let k = &ev.keystroke;
        let key = k.key.as_str();
        let (ctrl, shift) = (k.modifiers.control && !k.modifiers.alt, k.modifiers.shift);
        if ctrl && key == "f" {
            if let Some(sv) = self.sv_mut(id) { if tbl { sv.focus = Focus::Filter; } else { sv.search_open = true; sv.focus = Focus::Search; } sv.search.all = true; sv.filter.all = true; }
            cx.notify();
            return true;
        }
        let clip = if ctrl && key == "v" { cx.read_from_clipboard().and_then(|c| c.text()) } else { None };
        if focus != Focus::None {
            match key {
                "escape" => { if let Some(sv) = self.sv_mut(id) { sv.focus = Focus::None; if focus == Focus::Search { sv.search_open = false; sv.search = LineInput::default(); sv.matches.clear(); } } cx.notify(); return true; }
                "enter" if focus == Focus::Search => { self.sv_step(id, !shift, cx); return true; }
                "enter" => return true,
                _ => {}
            }
            if ctrl && key != "a" && key != "v" { return false; }
            let Some(sv) = self.sv_mut(id) else { return true };
            let inp = if focus == Focus::Filter { &mut sv.filter } else { &mut sv.search };
            let changed = inp.key(key, k.key_char.as_deref(), ctrl, clip);
            match (changed, focus) {
                (Some(true), Focus::Filter) => self.sv_derive(id, cx),
                (Some(true), _) => { sv.cur = 0; self.sv_research(id); self.sv_goto_match(id, cx); }
                _ => {}
            }
            cx.notify();
            return changed.is_some();
        }
        if ctrl && key == "c" { self.sv_copy(id, shift, cx); return true; }
        if ctrl { return false; }
        self.sv_nav(id, key, cx)
    }

    /// Arrow-key navigation of the cell / row selection.
    fn sv_nav(&mut self, id: u64, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(sv) = self.sv_mut(id) else { return false };
        match &mut sv.body {
            Body::Table(ts) => {
                let n = ts.order.len();
                if n == 0 { return false; }
                let (row, col) = ts.sel.unwrap_or((ts.order[0], 0));
                let pos = ts.order.iter().position(|r| *r == row).unwrap_or(0);
                let (np, nc) = match key { "up" => (pos.saturating_sub(1), col), "down" => ((pos + 1).min(n - 1), col), "left" => (pos, col.saturating_sub(1)), "right" => (pos, (col + 1).min(ts.t.cols.saturating_sub(1))),
                    "pageup" => (pos.saturating_sub(20), col), "pagedown" => ((pos + 20).min(n - 1), col), "home" => (0, col), "end" => (n - 1, col), _ => return false };
                ts.sel = Some((ts.order[np], nc));
                ts.vs.scroll_to_item(np, ScrollStrategy::Nearest);
            }
            Body::Tree(tr) => {
                let n = tr.rows.len();
                if n == 0 { return false; }
                let pos = tr.sel.and_then(|s| tr.rows.iter().position(|r| *r == VRow::Node(s))).unwrap_or(0);
                let node_at = |p: usize, rows: &[VRow]| match rows[p] { VRow::Node(i) => Some(i), VRow::More(..) => None };
                let cur = tr.sel.unwrap_or(0);
                match key {
                    "up" | "down" | "pageup" | "pagedown" | "home" | "end" => {
                        let np = match key { "up" => pos.saturating_sub(1), "down" => (pos + 1).min(n - 1), "pageup" => pos.saturating_sub(20), "pagedown" => (pos + 20).min(n - 1), "home" => 0, _ => n - 1 };
                        if let Some(i) = node_at(np, &tr.rows) { tr.sel = Some(i); }
                        tr.vs.scroll_to_item(np, ScrollStrategy::Nearest);
                    }
                    "right" | "enter" | "left" => {
                        if tr.sel.is_none() { tr.sel = Some(0); }
                        let open = tr.open[cur as usize];
                        if key == "left" && !open && tr.a.nodes[cur as usize].parent != NONE { tr.sel = Some(tr.a.nodes[cur as usize].parent); }
                        else if tr.a.expandable(cur) && (key == "enter" || open != (key == "right")) { tr.open[cur as usize] ^= true; tr.rows = visible(&tr.a, &tr.open, &tr.extra); }
                        else if key == "right" && open && tr.a.nodes[cur as usize].nkids > 0 { tr.sel = Some(cur + 1); }
                    }
                    _ => return false,
                }
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    // ---------------- scripted hooks ----------------
    /// `sv:<cmd>`: delim:<char|auto|tab> header sort:<col> filter:<text> cell:<row>:<col> copy[:row] expand:<all|collapse|N> sel:<row text> search:<text> next prev menu:<row text> mact:<path|value|json> more:<row text> mode:<m> goto dump:<file>
    #[cfg(feature = "testhooks")]
    pub(crate) fn sv_hook(&mut self, arg: &str, cx: &mut Context<Self>) -> Option<u64> {
        let Some(id) = self.tabs.get(self.active).map(|t| t.id) else { return None };
        let (c, a) = arg.split_once(':').unwrap_or((arg, ""));
        let num = |s: &str| s.parse::<usize>().unwrap_or(0);
        let find = |this: &Self, text: &str| -> Option<u32> {
            let Body::Tree(tr) = &this.sv_ref(id)?.body else { return None };
            tr.rows.iter().find_map(|r| match r { VRow::Node(i) if tr.a.label(*i) == text || tr.a.nodes[*i as usize].path == text => Some(*i), _ => None })
        };
        match c {
            "delim" => { let d = match a { "auto" => None, "tab" => Some(b'\t'), "semi" => Some(b';'), "comma" => Some(b','), "pipe" => Some(b'|'), s => s.bytes().next() }; if let Some(sv) = self.sv_mut(id) { sv.delim = d; } self.sv_reparse(id, cx); return Some(500); }
            "header" => { self.sv_toggle_header(id, cx); return Some(500); }
            "sort" => self.sv_sort(id, num(a), cx),
            "filter" => { if let Some(sv) = self.sv_mut(id) { sv.filter.set(a); sv.filter.all = false; } self.sv_derive(id, cx); }
            "cell" => { let p: Vec<usize> = a.split(':').map(num).collect(); if p.len() == 2 { let r = match self.sv_ref(id).map(|s| &s.body) { Some(Body::Table(ts)) => ts.order.get(p[0]).copied(), _ => None }; if let Some(r) = r { self.sv_pick(id, r, p[1], cx); } } }
            "copy" => self.sv_copy(id, a == "row", cx),
            "expand" => match a { "all" => self.sv_expand(id, None, cx), "collapse" => self.sv_expand(id, Some(1), cx), n => self.sv_expand(id, Some(num(n)), cx) },
            "sel" => { if let Some(n) = find(self, a) { self.sv_select_node(id, n, cx); } }
            "toggle" => { if let Some(n) = find(self, a) { self.sv_toggle(id, n); cx.notify(); } }
            "search" => { if let Some(sv) = self.sv_mut(id) { sv.search_open = true; sv.focus = Focus::Search; sv.search.set(a); sv.search.all = false; sv.cur = 0; } self.sv_research(id); self.sv_goto_match(id, cx); }
            "next" => self.sv_step(id, true, cx),
            "prev" => self.sv_step(id, false, cx),
            "menu" => { if let Some(n) = find(self, a) { self.sv_menu_open(id, point(px(420.), px(240.)), n, cx); } }
            "mact" => self.sv_menu_act(id, a, cx),
            "more" => { if let Some(n) = find(self, a) { self.sv_show_more(id, n, cx); } }
            "mode" => self.sv_set_mode(id, match a { "preview" => PMode::Preview, "split" => PMode::Split, _ => PMode::Source }, cx),
            "goto" => { let e = self.sv_ref(id).and_then(|s| if let Body::Tree(tr) = &s.body { tr.a.error.clone() } else { None }); if let Some(e) = e { self.sv_goto_source(id, e.line, e.col, cx); } }
            "dump" => {
                let mut o = String::new();
                if let Some(sv) = self.sv_ref(id) {
                    o += &format!("focus {:?} filter {:?} search {:?} matches {} cur {} menu {}\n", sv.focus, sv.filter.text, sv.search.text, sv.matches.len(), sv.cur, sv.menu.is_some());
                    match &sv.body {
                        Body::Loading => o += "loading\n",
                        Body::Refused(m) => o += &format!("refused {m}\n"),
                        Body::Table(ts) => {
                            o += &format!("table rows {} cols {} delim {} header {:?} shown {} sort {:?} sel {:?} trunc {}\n", ts.t.rows.len(), ts.t.cols, ts.t.delim as char, ts.t.headers, ts.order.len(), ts.sort, ts.sel, ts.t.truncated);
                            for r in ts.order.iter().take(8) { o += &format!("  {:?}\n", ts.t.rows[*r as usize]); }
                        }
                        Body::Tree(tr) => {
                            o += &format!("tree nodes {} rows {} sel {:?} err {:?} trunc {}\n", tr.a.nodes.len(), tr.rows.len(), tr.sel, tr.a.error, tr.a.truncated);
                            for r in tr.rows.iter().take(40) { match r { VRow::Node(i) => o += &format!("  {}{} [{}] {}\n", "  ".repeat(tr.a.nodes[*i as usize].depth as usize), tr.a.label(*i), type_badge(tr.a.nodes[*i as usize].kind), value_text(&tr.a.nodes[*i as usize])), VRow::More(c, n) => o += &format!("  more {c} {n}\n") } }
                        }
                    }
                }
                let _ = std::fs::write(a, o);
            }
            _ => {}
        }
        None
    }

    fn sv_toggle_header(&mut self, id: u64, cx: &mut Context<Self>) {
        let cur = match self.sv_ref(id).map(|s| &s.body) { Some(Body::Table(ts)) => ts.t.headers.is_some(), _ => true };
        if let Some(sv) = self.sv_mut(id) { sv.header = Some(!cur); }
        self.sv_reparse(id, cx);
    }

    fn sv_menu_act(&mut self, id: u64, what: &str, cx: &mut Context<Self>) {
        let Some(sv) = self.sv_mut(id) else { return };
        let node = sv.menu.take().map(|m| m.1).or(match &sv.body { Body::Tree(tr) => tr.sel, _ => None });
        let (Some(node), Body::Tree(tr)) = (node, &mut sv.body) else { return };
        let text = match what {
            "path" => tr.a.nodes[node as usize].path.clone(),
            "value" => copy_value(&tr.a, node),
            "json" => to_json(&tr.a, node),
            "expand" | "collapse" => {
                let (s, e) = (node as usize, tr.a.nodes[node as usize].end as usize);
                for i in s..e { if tr.a.expandable(i as u32) { tr.open[i] = what == "expand"; } }
                tr.rows = visible(&tr.a, &tr.open, &tr.extra);
                cx.notify();
                return;
            }
            _ => return,
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        cx.notify();
    }

    // ---------------- view ----------------

    /// Source / Preview / Split around the editor body of a structured tab.
    pub(crate) fn sv_body(&self, ti: usize, body: AnyElement, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let Some(t) = self.tabs.get(ti) else { return body };
        let wrap = |e: AnyElement| div().flex_1().min_w_0().h_full().flex().flex_col().child(e);
        let content: AnyElement = match t.x.pmode {
            PMode::Source => body,
            PMode::Preview => self.sv_view(ti, p, cx),
            PMode::Split => h_flex().flex_1().min_h_0().child(wrap(body)).child(div().w(px(1.)).h_full().flex_none().bg(p.border)).child(wrap(self.sv_view(ti, p, cx))).into_any_element(),
        };
        v_flex().flex_1().min_w_0().min_h_0().child(self.sv_toolbar(ti, p, cx)).child(content).into_any_element()
    }

    fn sv_input(&self, id: &'static str, inp: &LineInput, ph: &str, focused: bool, w: f32, p: Palette, fid: u64, which: Focus, cx: &mut Context<Self>) -> Stateful<Div> {
        let b = inp.text.char_indices().nth(inp.cur).map(|x| x.0).unwrap_or(inp.text.len());
        let caret = || div().w(px(1.)).h(px(14.)).flex_none().bg(p.fg);
        div().id(id).h(px(24.)).w(px(w)).flex_none().px_2().flex().items_center().overflow_hidden().whitespace_nowrap().rounded(px(theme::CTRL)).bg(p.editor)
            .border_1().border_color(if focused { p.accent } else { p.border }).text_xs().text_color(p.fg).cursor_text().tooltip(crate::tip(match id { "sv-filter" => "Type to show only rows that contain this text in any column; Esc clears", "sv-search" => "Type to highlight keys and values containing this text; use the arrows to jump between matches", _ => "Text input" }))
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| { this.find_active = false; this.tree_focus = false; if let Some(sv) = this.sv_mut(fid) { sv.focus = which; } cx.stop_propagation(); cx.notify(); }))
            .child(if inp.text.is_empty() && !focused { div().text_color(p.fg_dim).child(ph.to_string()).into_any_element() }
                   else { h_flex().child(inp.text[..b].to_string()).children(focused.then(caret)).child(inp.text[b..].to_string()).into_any_element() })
    }

    fn sv_toolbar(&self, ti: usize, p: Palette, cx: &mut Context<Self>) -> Div {
        let Some(t) = self.tabs.get(ti) else { return div() };
        let (id, m, sv) = (t.id, t.x.pmode, &t.x.sv);
        let k = kind(&t.path);
        let seg = move |bid: &'static str, label: &str, on: bool| div().id(bid).h(px(22.)).px_3().flex().items_center().rounded(px(theme::CTRL - 1.0)).text_xs().cursor_pointer()
            .text_color(if on { p.fg } else { p.fg_dim }).when(on, |d| d.bg(p.hover)).child(label.to_string());
        let btn = move |bid: &'static str, label: &str, on: bool| small_btn(bid, label, on, p).px_2().border_1().border_color(p.border);
        let mut bar = h_flex().flex_none().flex_wrap().gap_2().px_2().py(px(4.)).items_center().border_b_1().border_color(p.border)
            .child(h_flex().p(px(2.)).gap(px(2.)).rounded(px(theme::CTRL)).bg(p.editor).border_1().border_color(p.border)
                .child(seg("sv-src", "Source", m == PMode::Source).tooltip(crate::tip("Show only the file text")).on_click(cx.listener(move |this, _, _, cx| this.sv_set_mode(id, PMode::Source, cx))))
                .child(seg("sv-prev", "Preview", m == PMode::Preview).tooltip(crate::tip("Show only the parsed table or tree")).on_click(cx.listener(move |this, _, _, cx| this.sv_set_mode(id, PMode::Preview, cx))))
                .child(seg("sv-split", "Split", m == PMode::Split).tooltip(crate::tip("Show the file text and the parsed view side by side")).on_click(cx.listener(move |this, _, _, cx| this.sv_set_mode(id, PMode::Split, cx)))));
        if m == PMode::Source { return bar; }
        match (&sv.body, k) {
            (Body::Table(ts), _) => {
                let auto_d = if k == Some(Structured::Tsv) { Some(b'\t') } else { None };
                let cur = sv.delim.or(auto_d);
                let dl = |bid: &'static str, label: &str, d: Option<u8>| {
                    let on = cur == d && (d.is_some() || sv.delim.is_none() && auto_d.is_none());
                    btn(bid, label, on).tooltip(crate::tip(match d { None => "Detect the delimiter automatically from the file".to_string(), Some(c) => format!("Split columns on the {} character", delim_name(c)) })).on_click(cx.listener(move |this, _, _, cx| { if let Some(s) = this.sv_mut(id) { s.delim = d; } this.sv_reparse(id, cx); }))
                };
                let hdr = ts.t.headers.is_some();
                bar = bar.child(h_flex().gap_1().items_center().child(div().text_xs().text_color(p.fg_dim).child("Delimiter"))
                    .child(dl("sv-d-auto", "Auto", None)).child(dl("sv-d-c", ",", Some(b','))).child(dl("sv-d-s", ";", Some(b';'))).child(dl("sv-d-t", "Tab", Some(b'\t'))).child(dl("sv-d-p", "|", Some(b'|'))))
                    .child(btn("sv-hdr", "First row is header", hdr).tooltip(crate::tip("Use the first row as column names instead of data; click to switch")).on_click(cx.listener(move |this, _, _, cx| this.sv_toggle_header(id, cx))))
                    .child(self.sv_input("sv-filter", &sv.filter, "Filter rows...", sv.focus == Focus::Filter, 190., p, id, Focus::Filter, cx));
            }
            (Body::Tree(_), _) => {
                let n = sv.matches.len();
                bar = bar.child(h_flex().gap_1().items_center()
                    .child(btn("sv-ea", "Expand all", false).tooltip(crate::tip("Open every node of the tree")).on_click(cx.listener(move |this, _, _, cx| this.sv_expand(id, None, cx))))
                    .child(btn("sv-ca", "Collapse all", false).tooltip(crate::tip("Close every node, keeping only the top level")).on_click(cx.listener(move |this, _, _, cx| this.sv_expand(id, Some(1), cx))))
                    .child(btn("sv-l2", "Level 2", false).tooltip(crate::tip("Expand the tree down to depth 2")).on_click(cx.listener(move |this, _, _, cx| this.sv_expand(id, Some(2), cx))))
                    .child(btn("sv-l3", "Level 3", false).tooltip(crate::tip("Expand the tree down to depth 3")).on_click(cx.listener(move |this, _, _, cx| this.sv_expand(id, Some(3), cx)))))
                    .child(h_flex().gap_1().items_center()
                        .child(self.sv_input("sv-search", &sv.search, "Search keys and values...", sv.focus == Focus::Search, 210., p, id, Focus::Search, cx))
                        .child(div().id("sv-count").tooltip(crate::tip("Current match / total matches of the search")).min_w(px(44.)).text_xs().text_color(p.fg_dim).child(if sv.search.text.is_empty() { String::new() } else if n == 0 { "no match".into() } else { format!("{}/{}", sv.cur + 1, n) }))
                        .child(btn("sv-sprev", "\u{25B2}", false).tooltip(crate::tip("Jump to the previous search match")).on_click(cx.listener(move |this, _, _, cx| this.sv_step(id, false, cx))))
                        .child(btn("sv-snext", "\u{25BC}", false).tooltip(crate::tip("Jump to the next search match")).on_click(cx.listener(move |this, _, _, cx| this.sv_step(id, true, cx)))));
            }
            _ => {}
        }
        bar
    }

    /// The structured preview of tab `ti`.
    pub(crate) fn sv_view(&self, ti: usize, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let Some(t) = self.tabs.get(ti) else { return div().into_any_element() };
        let (id, sv) = (t.id, &t.x.sv);
        let msg = |s: String, c: Hsla| div().flex_1().p_4().text_sm().text_color(c).child(s).into_any_element();
        match &sv.body {
            Body::Loading => msg("Parsing...".into(), p.fg_dim),
            Body::Refused(m) => msg(m.clone(), p.warn),
            Body::Table(ts) => self.sv_table(id, ts, kind(&t.path), p, cx),
            Body::Tree(tr) => self.sv_tree(id, tr, kind(&t.path), p, cx),
        }
    }

    fn sv_table(&self, id: u64, ts: &TableSt, k: Option<Structured>, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let _ = k;
        let total: f32 = NUM_W + ts.widths.iter().sum::<f32>().max(1.0);
        let (vs, hs) = (ts.vs.clone(), ts.hs.clone());
        let view_w = self.vp_w;
        let head = {
            let (first, last, x0) = col_window(&ts.widths, -f32::from(hs.offset().x) - NUM_W, view_w);
            h_flex().w(px(total)).h(px(HEAD_H)).flex_none().bg(p.panel).border_b_1().border_color(p.border)
                .child(div().w(px(NUM_W)).h_full().flex_none().border_r_1().border_color(p.border))
                .child(div().w(px(x0)).flex_none())
                .children((first..last.min(ts.widths.len())).map(|c| {
                    let name = header_label(&ts.t, c);
                    let arrow = match ts.sort { Some((sc, asc)) if sc == c => if asc { " \u{25B2}" } else { " \u{25BC}" }, _ => "" };
                    let w = ts.widths[c];
                    div().id(("svh", c)).relative().w(px(w)).h_full().flex_none().px_2().flex().items_center().text_xs().font_weight(FontWeight::BOLD)
                        .border_r_1().border_color(p.border).overflow_hidden().whitespace_nowrap().text_color(if ts.t.headers.is_some() { p.fg } else { p.fg_dim })
                        .cursor_pointer().hover(|d| d.bg(p.hover)).tooltip(crate::tip(format!("{name} - click to sort by this column; click again to reverse, once more to clear"))).on_click(cx.listener(move |this, _, _, cx| this.sv_sort(id, c, cx)))
                        .child(format!("{name}{arrow}"))
                        .child(div().id(("svhr", c)).absolute().top_0().bottom_0().right(px(-2.)).w(px(6.)).cursor_col_resize().tooltip(crate::tip("Drag to resize this column"))
                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                if let Some(Body::Table(ts)) = this.sv_mut(id).map(|s| &mut s.body) { let w0 = ts.widths.get(c).copied().unwrap_or(100.); if let Some(sv) = this.sv_mut(id) { sv.drag = Some((c, f32::from(ev.position.x), w0)); } }
                                cx.stop_propagation(); cx.notify();
                            })))
                }))
        };
        let n = ts.order.len();
        let list = uniform_list(("svtr", id as usize), n, cx.processor(move |this: &mut Nib, range: Range<usize>, _w, cx| {
            let view_w = this.vp_w;
            let Some(SvState { body: Body::Table(ts), .. }) = this.sv_ref(id) else { return vec![] };
            let (first, last, x0) = col_window(&ts.widths, -f32::from(ts.hs.offset().x) - NUM_W, view_w);
            let last = last.min(ts.widths.len());
            let total: f32 = NUM_W + ts.widths.iter().sum::<f32>().max(1.0);
            range.filter_map(|pos| {
                let r = *ts.order.get(pos)?;
                let row = ts.t.rows.get(r as usize)?;
                Some(h_flex().h(px(ROW_H)).w(px(total)).flex_none().when(pos % 2 == 1, |d| d.bg(p.hover.opacity(0.35)))
                    .child(div().w(px(NUM_W)).h_full().flex_none().pr_2().flex().items_center().justify_end().text_xs().text_color(p.fg_dim).border_r_1().border_color(p.border.opacity(0.5)).child((r + 1).to_string()))
                    .child(div().w(px(x0)).flex_none())
                    .children((first..last).map(|c| {
                        let sel = ts.sel == Some((r, c));
                        let cell = row.get(c).map(|s| s.as_str()).unwrap_or("");
                        div().id(("svc", (pos % 4096) * 16384 + c)).w(px(ts.widths[c])).h_full().flex_none().px_2().flex().items_center().text_xs().whitespace_nowrap().overflow_hidden()
                            .border_r_1().border_color(p.border.opacity(0.5)).text_color(p.fg).when(sel, |d| d.bg(p.selection))
                            .when(cell.chars().count() > 20, |d| d.tooltip(crate::tip(cell.to_string()))).on_click(cx.listener(move |this, _, _, cx| this.sv_pick(id, r, c, cx)))
                            .child(cell_line(cell))
                    })))
            }).collect::<Vec<_>>()
        })).size_full().track_scroll(&vs);
        let grid = div().id(("svgrid", id as usize)).size_full().overflow_x_scroll().track_scroll(&hs)
            .child(v_flex().w(px(total)).min_w_full().h_full().child(head).child(div().flex_1().min_h_0().child(list)));
        let tb = &ts.t;
        let mut status = format!("{} rows \u{00D7} {} cols, {} ({})", sqlview::group(tb.rows.len() as u64), tb.cols, tb.delim as char, delim_name(tb.delim));
        if n != tb.rows.len() { status += &format!("   showing {} after filter", sqlview::group(n as u64)); }
        status += if tb.headers.is_some() { "   header: first row" } else { "   header: none (generic Col N)" };
        let note = tb.truncated.then(|| div().text_color(p.warn).child("Truncated: a size, row, column or cell limit was reached"));
        let sel_note = ts.sel.map(|(r, c)| format!("   row {} col {}", r + 1, c + 1));
        v_flex().flex_1().min_w_0().min_h_0().bg(p.editor)
            .child(div().relative().flex_1().min_h_0().min_w_0().child(grid).child(Scrollbar::vertical(&ts.vs)))
            .child(h_flex().flex_none().h(px(22.)).px_2().gap_3().items_center().border_t_1().border_color(p.border).text_xs().text_color(p.fg_dim)
                .child(div().id("sv-status").tooltip(crate::tip("Number of rows and columns, the delimiter and how the header row is read")).child(status)).children(sel_note).children(note))
            .into_any_element()
    }

    fn sv_tree(&self, id: u64, tr: &TreeSt, k: Option<Structured>, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let n = tr.rows.len();
        let vs = tr.vs.clone();
        let list = uniform_list(("svtt", id as usize), n, cx.processor(move |this: &mut Nib, range: Range<usize>, _w, cx| {
            let Some(sv) = this.sv_ref(id) else { return vec![] };
            let Body::Tree(tr) = &sv.body else { return vec![] };
            let cur_match = sv.matches.get(sv.cur).copied();
            range.filter_map(|ix| {
                let row = *tr.rows.get(ix)?;
                match row {
                    VRow::More(c, rem) => {
                        let depth = tr.a.nodes[c as usize].depth as usize + 1;
                        Some(h_flex().id(("svm", ix)).h(px(TREE_H)).w_full().flex_none().pl(px(8. + depth as f32 * 16. + 16.)).items_center().text_xs().text_color(p.info).cursor_pointer().hover(|d| d.bg(p.hover))
                            .tooltip(crate::tip("Show the remaining items of this array or object")).on_click(cx.listener(move |this, _, _, cx| this.sv_show_more(id, c, cx)))
                            .child(format!("Show {} more", sqlview::group(rem as u64))).into_any_element())
                    }
                    VRow::Node(i) => {
                        let n = &tr.a.nodes[i as usize];
                        let (is_sel, is_cur) = (tr.sel == Some(i), cur_match == Some(i));
                        let hit = sv.matches.binary_search(&i).is_ok();
                        let exp = tr.a.expandable(i);
                        let open = tr.open[i as usize];
                        let in_arr = n.parent != NONE && tr.a.nodes[n.parent as usize].kind == Kind::Array;
                        let (vc, mono) = match n.kind { Kind::Str => (p.string, true), Kind::Num => (p.number, true), Kind::Bool | Kind::Null => (p.keyword, true), _ => (p.fg_dim, false) };
                        let full = (n.kind == Kind::Str && (n.preview.chars().count() > 200 || n.preview.contains('\n'))).then(|| n.preview.chars().take(1000).collect::<String>());
                        let vtext = value_text(n);
                        let guides = (0..n.depth as usize).map(|d| div().w(px(16.)).h_full().flex_none().when(d > 0, |x| x.border_l_1().border_color(p.border)));
                        let mut el = h_flex().id(("svt", ix)).h(px(TREE_H)).w_full().flex_none().pl(px(8.)).items_center().text_size(px(12.5)).font_family(theme::mono_font()).cursor_pointer()
                            .when(is_sel, |d| d.bg(p.selection)).when(!is_sel && is_cur, |d| d.bg(p.warn.opacity(0.35))).when(!is_sel && !is_cur && hit, |d| d.bg(p.warn.opacity(0.16)))
                            .when(!is_sel && !is_cur && !hit, |d| d.hover(|d| d.bg(p.hover)))
                            .on_click(cx.listener(move |this, _, _, cx| { this.tree_focus = false; if let Some(Body::Tree(tr)) = this.sv_mut(id).map(|s| &mut s.body) { tr.sel = Some(i); } cx.notify(); }))
                            .on_mouse_down(MouseButton::Right, cx.listener(move |this, ev: &MouseDownEvent, _, cx| { this.sv_menu_open(id, ev.position, i, cx); cx.stop_propagation(); }))
                            .children(guides)
                            .child(div().id(("svch", ix)).w(px(16.)).h_full().flex_none().flex().items_center().justify_center().text_color(p.fg_dim).text_size(px(11.))
                                .when(exp, |d| d.cursor_pointer().tooltip(crate::tip(if open { "Collapse this node" } else { "Expand this node" })).on_click(cx.listener(move |this, _, _, cx| { this.sv_toggle(id, i); cx.stop_propagation(); cx.notify(); })))
                                .child(if exp { if open { "\u{25BE}" } else { "\u{25B8}" } } else { "" }))
                            .child(div().id(("svl", ix)).tooltip(crate::tip(tr.a.label(i))).flex_none().max_w(px(260.)).truncate().text_color(if in_arr { p.fg_dim } else { p.variable }).child(tr.a.label(i)))
                            .child(div().flex_none().text_color(p.fg_dim).child(": "))
                            .child(div().id(("svv", ix)).when(vtext.chars().count() > 40, |d| d.tooltip(crate::tip(vtext.clone()))).flex_1().min_w_0().truncate().text_color(vc).when(!mono, |d| d.font_family(theme::ui_font())).child(vtext))
                            .child(div().id(("svb", ix)).tooltip(crate::tip(match n.kind { Kind::Null => "Value type: null", Kind::Bool => "Value type: boolean", Kind::Num => "Value type: number", Kind::Str => "Value type: string", Kind::Array => "Value type: array (list)", Kind::Object => "Value type: object (key/value map)" })).flex_none().mx_2().px(px(5.)).rounded(px(3.)).bg(p.hover).text_size(px(10.)).text_color(p.fg_dim).child(type_badge(n.kind)));
                        if let Some(f) = full { el = el.tooltip(move |_, cx| cx.new(|_| Tip(f.clone().into())).into()); }
                        Some(el.into_any_element())
                    }
                }
            }).collect::<Vec<_>>()
        })).size_full().track_scroll(&vs);
        let a = &tr.a;
        let banner = a.error.as_ref().map(|e| {
            let (line, col) = (e.line, e.col);
            let text = if line > 0 { format!("Parse error at line {line}:{col}: {}", e.msg) } else { e.msg.clone() };
            h_flex().flex_none().gap_2().px_3().py(px(5.)).items_center().bg(p.error.opacity(0.14)).border_b_1().border_color(p.error.opacity(0.5)).text_xs().text_color(p.error)
                .child(div().id("sv-err").tooltip(crate::tip(text.clone())).flex_1().min_w_0().truncate().child(text))
                .children((line > 0).then(|| small_btn("sv-goto", "Go to line", false, p).tooltip(crate::tip("Show the parse error position in the source text")).px_2().border_1().border_color(p.border).text_color(p.fg).on_click(cx.listener(move |this, _, _, cx| this.sv_goto_source(id, line, col, cx)))))
        });
        let mut status = format!("{} nodes", sqlview::group(a.nodes.len() as u64));
        if let Some(k) = k { status = format!("{}, {status}", kind_label(k)); }
        let note = a.truncated.then(|| div().text_color(p.warn).child("Truncated: a size, depth or node limit was reached"));
        let body: AnyElement = if a.nodes.len() <= 1 && a.error.is_some() { div().flex_1().into_any_element() } else { div().relative().flex_1().min_h_0().min_w_0().child(list).child(Scrollbar::vertical(&tr.vs)).into_any_element() };
        v_flex().flex_1().min_w_0().min_h_0().bg(p.editor).children(banner).child(body)
            .child(h_flex().flex_none().h(px(22.)).px_2().gap_3().items_center().border_t_1().border_color(p.border).text_xs().text_color(p.fg_dim)
                .child(div().id("sv-tstatus").tooltip(crate::tip("Document type and number of nodes in the tree")).child(status)).children(tr.sel.map(|s| div().id("sv-path").tooltip(crate::tip("Path of the selected node; right-click a row to copy it")).flex_1().min_w_0().truncate().child(format!("path: {}", if a.nodes[s as usize].path.is_empty() { "(root)" } else { &a.nodes[s as usize].path })))).children(note))
            .into_any_element()
    }

    /// Right-click menu of a tree row.
    pub(crate) fn sv_menu_popup(&self, p: Palette, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.tabs.get(self.active)?;
        let (at, node) = t.x.sv.menu?;
        let id = t.id;
        let Body::Tree(tr) = &t.x.sv.body else { return None };
        let cont = tr.a.expandable(node);
        let mut items = vec![("Copy path (JSON pointer)", "path"), ("Copy value", "value"), ("Copy as JSON", "json")];
        if cont { items.push(("Expand all below", "expand")); items.push(("Collapse all below", "collapse")); }
        let (w, h) = (230.0f32, items.len() as f32 * 28.0 + 10.0);
        let x = f32::from(at.x).min(self.vp_w - w - 4.0).max(4.0);
        let y = f32::from(at.y).min(self.vp_h - h - 4.0).max(4.0);
        let bg: Hsla = if self.mode.is_dark() { hsla(0., 0., 0.17, 1.) } else { hsla(0., 0., 0.98, 1.) };
        Some(div().absolute().top(px(y)).left(px(x)).occlude().w(px(w)).p_1().rounded(px(RADIUS)).bg(bg).shadow_lg()
            .border_1().border_color(p.border).text_sm().text_color(p.fg).flex().flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .children(items.into_iter().enumerate().map(|(k, (label, act))| {
                h_flex().id(("svmn", k)).h(px(28.)).px_2().items_center().rounded(px(theme::CTRL)).cursor_pointer()
                    .hover(|d| d.bg(p.hover)).active(|d| d.bg(p.border))
                    .tooltip(crate::tip(match act { "path" => "Copy the path of this node as a JSON pointer", "value" => "Copy this node's value as text", "json" => "Copy this node as formatted JSON", "expand" => "Open this node and everything below it", _ => "Close this node and everything below it" })).on_click(cx.listener(move |this, _, _, cx| this.sv_menu_act(id, act, cx)))
                    .child(label)
            })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn tbl(rows: &[&[&str]]) -> Table {
        let rows: Vec<Vec<String>> = rows.iter().map(|r| r.iter().map(|s| s.to_string()).collect()).collect();
        Table { headers: None, cols: rows.iter().map(|r| r.len()).max().unwrap_or(0), rows, truncated: false, delim: b',' }
    }

    fn arena(src: &str) -> Arena { Arena::build(nib_md::parse_json(src)) }

    #[test]
    fn kinds_and_default_modes() {
        assert_eq!(kind(Path::new("a.CSV")), Some(Structured::Csv));
        assert_eq!(kind(Path::new("a.yml")), Some(Structured::Yaml));
        assert_eq!(kind(Path::new("a.mmd")), None);
        assert_eq!(kind(Path::new("a.rs")), None);
        assert_eq!(default_mode(Path::new("a.csv"), 100), PMode::Preview);
        assert_eq!(default_mode(Path::new("a.tsv"), 3 * 1024 * 1024), PMode::Source);
        assert_eq!(default_mode(Path::new("a.json"), 100), PMode::Source);
    }

    #[test]
    fn numeric_aware_sort() {
        let t = tbl(&[&["10"], &["9"], &["abc"], &[""], &["2.5"], &["-1"], &["Bob"], &["1,000"]]);
        let o = derive_order(&t, Some((0, true)), "");
        let names: Vec<&str> = o.iter().map(|i| t.rows[*i as usize][0].as_str()).collect();
        assert_eq!(names, ["-1", "2.5", "9", "10", "1,000", "abc", "Bob", ""]);
        let d = derive_order(&t, Some((0, false)), "");
        let names: Vec<&str> = d.iter().map(|i| t.rows[*i as usize][0].as_str()).collect();
        assert_eq!(names, ["Bob", "abc", "1,000", "10", "9", "2.5", "-1", ""], "empty stays last when descending");
        assert_eq!(derive_order(&t, None, "").len(), 8);
    }

    #[test]
    fn sort_is_stable_and_cycles() {
        let t = tbl(&[&["1", "a"], &["1", "b"], &["1", "c"]]);
        assert_eq!(derive_order(&t, Some((0, true)), ""), vec![0, 1, 2]);
        assert_eq!(next_sort(None, 2), Some((2, true)));
        assert_eq!(next_sort(Some((2, true)), 2), Some((2, false)));
        assert_eq!(next_sort(Some((2, false)), 2), None);
        assert_eq!(next_sort(Some((1, false)), 2), Some((2, true)));
    }

    #[test]
    fn filter_matches_any_cell_case_insensitively() {
        let t = tbl(&[&["Alice", "NYC"], &["bob", "LA"], &["Carol", "nyc"]]);
        assert_eq!(derive_order(&t, None, "nyc"), vec![0, 2]);
        assert_eq!(derive_order(&t, None, "ALI"), vec![0]);
        assert_eq!(derive_order(&t, Some((0, false)), "nyc"), vec![2, 0]);
        assert!(derive_order(&t, None, "zzz").is_empty());
    }

    #[test]
    fn header_toggle_via_parser() {
        let src = "name,age\nann,30\nbob,25\n";
        let on = nib_md::parse_csv(src, &CsvOpts { delim: None, has_header: Some(true) });
        let off = nib_md::parse_csv(src, &CsvOpts { delim: None, has_header: Some(false) });
        assert_eq!(on.rows.len(), 2);
        assert_eq!(off.rows.len(), 3);
        assert_eq!(header_label(&on, 1), "age");
        assert_eq!(header_label(&off, 1), "Col 2");
        let semi = nib_md::parse_csv("a;b\n1;2\n", &CsvOpts { delim: Some(b';'), has_header: None });
        assert_eq!(semi.cols, 2);
    }

    #[test]
    fn widths_and_window() {
        let t = tbl(&[&["x", "a very long cell value indeed to widen the column a lot more than sixty characters wide"]]);
        let w = col_widths(&t, 7.0);
        assert!(w[0] >= 60.0 && w[0] < 100.0);
        assert_eq!(w[1], 360.0);
        let widths = vec![100.0; 1000];
        let (f, l, x0) = col_window(&widths, 0.0, 500.0);
        assert_eq!((f, x0), (0, 0.0));
        assert!(l < 12);
        let (f, l, x0) = col_window(&widths, 50_000.0, 500.0);
        assert!(f >= 490 && l <= 510 && (x0 - f as f32 * 100.0).abs() < 0.1);
        assert_eq!(col_window(&[], 0.0, 100.0), (0, 0, 0.0));
    }

    #[test]
    fn copy_text_helpers() {
        assert_eq!(row_tsv(&["a".into(), "b\tc".into(), "d\ne".into()]), "a\tb c\td e");
        assert_eq!(cell_line("x\ny"), "x y");
        assert!(cell_line(&"z".repeat(400)).ends_with("..."));
    }

    #[test]
    fn flatten_visible_rows_with_expansion() {
        let a = arena(r#"{"a":{"b":1,"c":[1,2]},"d":"x"}"#);
        // nodes: 0 root, 1 a, 2 b, 3 c, 4 c/0, 5 c/1, 6 d
        assert_eq!(a.nodes.len(), 7);
        assert_eq!(a.nodes[1].end, 6);
        let none = vec![false; 7];
        let x = HashMap::new();
        assert_eq!(visible(&a, &none, &x), vec![VRow::Node(0)]);
        let lvl1 = open_to_level(&a, 1);
        assert_eq!(visible(&a, &lvl1, &x), vec![VRow::Node(0), VRow::Node(1), VRow::Node(6)]);
        let lvl2 = open_to_level(&a, 2);
        assert_eq!(visible(&a, &lvl2, &x), vec![VRow::Node(0), VRow::Node(1), VRow::Node(2), VRow::Node(3), VRow::Node(6)]);
        let all = open_to_level(&a, 99);
        assert_eq!(visible(&a, &all, &x).len(), 7);
        assert_eq!(a.label(0), "root");
        assert_eq!(a.label(1), "a");
        assert_eq!(a.label(5), "1");
        assert_eq!(a.kids(1), vec![2, 3]);
    }

    #[test]
    fn big_arrays_get_show_more() {
        let src = format!("[{}]", (0..2500).map(|i| i.to_string()).collect::<Vec<_>>().join(","));
        let a = arena(&src);
        let open = open_to_level(&a, 1);
        let mut x = HashMap::new();
        let r = visible(&a, &open, &x);
        assert_eq!(r.len(), 1 + KIDS + 1);
        assert_eq!(*r.last().unwrap(), VRow::More(0, 1500));
        // revealing item 1800 widens the window enough
        let mut o = open.clone();
        reveal(&a, &mut o, &mut x, 1801);
        let r = visible(&a, &o, &x);
        assert!(r.contains(&VRow::Node(1801)));
        x.insert(0, 2500);
        assert_eq!(visible(&a, &open, &x).len(), 2501);
    }

    #[test]
    fn nested_show_more_does_not_swallow_siblings() {
        let big = format!("[{}]", (0..1200).map(|i| i.to_string()).collect::<Vec<_>>().join(","));
        let a = arena(&format!(r#"{{"big":{big},"after":1}}"#));
        let all = open_to_level(&a, 9);
        let r = visible(&a, &all, &HashMap::new());
        let after = a.nodes.iter().position(|n| n.key.as_deref() == Some("after")).unwrap() as u32;
        assert!(r.contains(&VRow::More(1, 200)));
        assert_eq!(*r.last().unwrap(), VRow::Node(after));
    }

    #[test]
    fn search_expands_to_match() {
        let a = arena(r#"{"users":[{"name":"Ann","tags":["x","needle"]},{"name":"Bob"}],"other":{"deep":{"k":"NEEDLE too"}}}"#);
        let m = search(&a, "needle", 100);
        assert_eq!(m.len(), 2);
        assert!(search(&a, "", 10).is_empty());
        assert_eq!(search(&a, "name", 100).len(), 2, "keys match");
        let mut open = open_to_level(&a, 0);
        let mut x = HashMap::new();
        assert_eq!(visible(&a, &open, &x), vec![VRow::Node(0)]);
        reveal(&a, &mut open, &mut x, m[1]);
        let rows = visible(&a, &open, &x);
        assert!(rows.contains(&VRow::Node(m[1])));
        let paths: Vec<&str> = a.nodes.iter().enumerate().filter(|(i, _)| open[*i]).map(|(_, n)| n.path.as_str()).collect();
        assert!(paths.contains(&"/other") && paths.contains(&"/other/deep") && paths.contains(&""));
        assert!(!rows.contains(&VRow::Node(m[0])), "unrelated branch stays closed");
        assert_eq!(search(&a, "a", 1).len(), 1, "cap respected");
    }

    #[test]
    fn json_copy_roundtrips() {
        let a = arena(r#"{"s":"a\"b\n","n":1.5,"b":true,"z":null,"l":[1,{"k":[]}]}"#);
        let j = to_json(&a, 0);
        let v: serde_json::Value = serde_json::from_str(&j).unwrap();
        assert_eq!(v["s"], "a\"b\n");
        assert_eq!(v["n"], 1.5);
        assert_eq!(v["l"][1]["k"], serde_json::json!([]));
        assert_eq!(copy_value(&a, 1), "a\"b\n");
        assert_eq!(copy_value(&a, 2), "1.5");
        assert_eq!(a.nodes[2].path, "/n");
        let yaml = Arena::build(nib_md::parse_yaml("a: &x {k: 1}\nb: *x\n"));
        assert!(yaml.nodes.len() >= 5 && yaml.error.is_none());
        assert!(to_json(&yaml, 0).contains("\"k\": 1"));
    }

    #[test]
    fn errors_keep_position() {
        let a = Arena::build(nib_md::parse_json("{\"a\": [1, 2,, 3]}"));
        let e = a.error.expect("error");
        assert_eq!(e.line, 1);
        assert!(e.col > 5);
        let j = Arena::build(nib_md::parse_jsonl("{\"a\":1}\n{\"a\":2}\nnot json\n"));
        assert_eq!(j.error.as_ref().map(|e| e.line), Some(3));
        assert_eq!(j.nodes.len(), 1 + 2 * 2, "rows before the error are kept");
    }

    #[test]
    fn huge_input_is_cheap() {
        let src = format!("[{}]", (0..150_000).map(|i| format!("{{\"i\":{i}}}")).collect::<Vec<_>>().join(","));
        let t = std::time::Instant::now();
        let a = arena(&src);
        let open = open_to_level(&a, 2);
        let r = visible(&a, &open, &HashMap::new());
        assert!(a.nodes.len() > 200_000 || a.truncated);
        assert_eq!(r.len(), 1 + KIDS * 2 + 1);
        assert!(t.elapsed().as_secs() < 10, "{:?}", t.elapsed());
    }
}
