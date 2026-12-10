//! Markdown / HTML preview: draws a `nib_md::Doc` with GPUI (virtualised by top-level block).
//! Nothing here fetches, runs or opens anything on its own: remote images are placeholders, links go through a confirm dialog.
use std::ops::Range;

use nib_md::{Align, Block, Inline, Resolved};

use super::*;
use std::{cell::RefCell, collections::HashMap, path::Path, rc::Rc};
use crate::views::{PKind, PMode, View};
use crate::{mermaid, webview};

/// Per-tab preview state.
pub struct PvState {
    pub doc: Option<Arc<nib_md::Doc>>,
    /// Buffer version the doc was parsed from (u64::MAX = never).
    pub ver: u64,
    pub pending: Option<u64>,
    pub list: ListState,
    /// Source line of every top-level block (0 = unknown).
    pub lines: Arc<Vec<u32>>,
    /// Last editor top line the preview was synced to.
    pub sync_line: Cell<usize>,
    /// Raw text of the buffer (HTML shown in the webview, Mermaid source); None for Markdown.
    pub text: Option<Arc<str>>,
    /// Mermaid fences of `doc`: block address -> ordinal in the document.
    pub ords: Arc<HashMap<usize, usize>>,
    /// HTML: the page's JavaScript runs (per file, off by default, never persisted).
    pub scripts: bool,
    /// HTML: use the simplified nib-md renderer even when WebView2 is available.
    pub simplified: bool,
}

impl Default for PvState {
    fn default() -> Self {
        PvState { doc: None, ver: u64::MAX, pending: None, list: ListState::new(0, ListAlignment::Top, px(600.)), lines: Arc::new(vec![]), sync_line: Cell::new(0), text: None, ords: Default::default(), scripts: false, simplified: false }
    }
}

// ---------------- pure helpers (unit tested) ----------------

/// http(s) URL that is safe to hand to the shell as ONE argument: no whitespace / control / quote / shell-special characters, has a host, no userinfo.
pub fn is_openable_url(u: &str) -> bool {
    // no trimming: surrounding whitespace is rejected below
    if u.len() > 2048 || u.is_empty() { return false; }
    if u.chars().any(|c| c.is_control() || c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '`' | '^' | '|' | '\\')) { return false; }
    let low = u.to_ascii_lowercase();
    let Some(rest) = low.strip_prefix("https://").or_else(|| low.strip_prefix("http://")) else { return false };
    let host = rest.split(|c| c == '/' || c == '?' || c == '#').next().unwrap_or("");
    !host.is_empty() && !host.contains('@') && host.chars().any(|c| c.is_ascii_alphanumeric())
}

/// Plain text of inline content (used for table column widths and tests).
pub fn plain_text(ins: &[Inline]) -> String {
    let mut s = String::new();
    for i in ins {
        match i {
            Inline::Text(t) | Inline::Code(t) => s.push_str(t),
            Inline::Emph(c) | Inline::Strong(c) | Inline::Strike(c) => s.push_str(&plain_text(c)),
            Inline::Link { children, .. } => s.push_str(&plain_text(children)),
            Inline::Image { alt, .. } => { s.push('['); s.push_str(alt); s.push(']'); }
            Inline::Break => s.push('\n'),
        }
    }
    s
}

/// Column widths in px from the longest cell text per column (clamped).
pub fn col_widths(head: &[Vec<Inline>], rows: &[Vec<Vec<Inline>>], cw: f32) -> Vec<f32> {
    let n = rows.iter().map(|r| r.len()).chain(std::iter::once(head.len())).max().unwrap_or(0);
    (0..n).map(|c| {
        let longest = std::iter::once(head).chain(rows.iter().map(|r| r.as_slice())).filter_map(|r| r.get(c))
            .map(|cell| plain_text(cell).lines().map(|l| l.chars().count()).max().unwrap_or(0)).max().unwrap_or(0);
        (longest as f32 * cw + 28.0).clamp(64.0, 380.0)
    }).collect()
}

/// Marker text of list item `i` (bullets by depth, "N." for ordered lists).
pub fn marker(ordered: bool, start: u64, i: usize, depth: usize) -> String {
    if ordered { format!("{}.", start + i as u64) } else { ["\u{2022}", "\u{25E6}", "\u{25AA}"][depth % 3].to_string() }
}

/// Index of the block that holds source `line` (1-based): the last block starting at or before it.
pub fn block_for_line(lines: &[u32], line: u32) -> usize {
    let mut best = 0;
    for (i, &l) in lines.iter().enumerate() { if l != 0 && l <= line { best = i; } else if l > line { break; } }
    best
}

fn buf_ver(b: &Buf) -> u64 { match b { Buf::Edit(e) => e.version + 1, _ => 0 } }

// ---------------- shell open (single argument, validated) ----------------

#[cfg(windows)]
#[link(name = "shell32")]
extern "system" { fn ShellExecuteW(hwnd: isize, op: *const u16, file: *const u16, params: *const u16, dir: *const u16, show: i32) -> isize; }

/// Unix: xdg-open (Linux) / open (macOS), resolved on PATH by us, the target as one argument (never an option).
#[cfg(not(windows))]
fn shell_open(target: &str) -> bool {
    if target.contains('\0') || target.starts_with('-') { return false; }
    let Some(exe) = crate::sys::find_exe(if cfg!(target_os = "macos") { "open" } else { "xdg-open" }) else { return false };
    std::process::Command::new(exe).arg(target).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().is_ok()
}

#[cfg(windows)]
fn shell_open(target: &str) -> bool {
    use std::os::windows::ffi::OsStrExt;
    let w = |s: &str| -> Vec<u16> { std::ffi::OsStr::new(s).encode_wide().chain(Some(0)).collect() };
    if target.contains('\0') { return false; }
    let (op, file) = (w("open"), w(target));
    unsafe { ShellExecuteW(0, op.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), 1) > 32 }
}

/// Open an http(s) URL in the default browser (the URL is validated; it is passed as one argument, never through cmd).
pub fn open_url(u: &str) -> bool { is_openable_url(u) && shell_open(u) }

/// Open a local .html / .htm file in the default browser.
pub fn open_html_file(p: &Path) -> bool {
    let ext = p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    (ext == "html" || ext == "htm") && p.is_file() && shell_open(&p.to_string_lossy())
}

// ---------------- rendering ----------------

#[derive(Clone)]
pub(crate) struct Pc { pub(crate) p: Palette, pub(crate) base: PathBuf, pub(crate) weak: WeakEntity<Nib>, pub(crate) dark: bool, pub(crate) mmd: Rc<RefCell<mermaid::Cache>>, pub(crate) ords: Arc<HashMap<usize, usize>> }

#[derive(Clone, Copy, Default)]
struct St { bold: bool, italic: bool, strike: bool, link: bool }

#[derive(Default)]
struct Flat { text: String, hl: Vec<(Range<usize>, HighlightStyle)>, links: Vec<(Range<usize>, String)> }

fn eid(s: &str) -> ElementId { ElementId::from(SharedString::from(s.to_string())) }

fn flatten(ins: &[Inline], st: St, c: &Pc, out: &mut Flat) {
    let style = |st: St, code: bool| -> Option<HighlightStyle> {
        if !(st.bold || st.italic || st.strike || st.link || code) { return None; }
        Some(HighlightStyle {
            color: if st.link { Some(c.p.info) } else { None },
            font_weight: st.bold.then_some(FontWeight::BOLD),
            font_style: st.italic.then_some(FontStyle::Italic),
            background_color: code.then_some(c.p.hover),
            underline: st.link.then(|| UnderlineStyle { thickness: px(1.), color: Some(c.p.info), wavy: false }),
            strikethrough: st.strike.then(|| StrikethroughStyle { thickness: px(1.), color: None }),
            fade_out: None,
        })
    };
    let push = |out: &mut Flat, t: &str, s: Option<HighlightStyle>| {
        let a = out.text.len();
        out.text.push_str(t);
        if let (Some(s), true) = (s, out.text.len() > a) { out.hl.push((a..out.text.len(), s)); }
    };
    for i in ins {
        match i {
            Inline::Text(t) => push(out, t, style(st, false)),
            Inline::Code(t) => push(out, t, style(st, true)),
            Inline::Emph(ch) => flatten(ch, St { italic: true, ..st }, c, out),
            Inline::Strong(ch) => flatten(ch, St { bold: true, ..st }, c, out),
            Inline::Strike(ch) => flatten(ch, St { strike: true, ..st }, c, out),
            Inline::Link { href, children } => {
                if is_openable_url(href) {
                    let a = out.text.len();
                    flatten(children, St { link: true, ..st }, c, out);
                    if out.text.len() > a { out.links.push((a..out.text.len(), href.trim().to_string())); }
                } else { flatten(children, st, c, out); }
            }
            Inline::Image { alt, .. } => push(out, &format!("[{}]", if alt.is_empty() { "image" } else { alt }), Some(HighlightStyle { color: Some(c.p.fg_dim), ..Default::default() })),
            Inline::Break => push(out, "\n", None),
        }
    }
}

fn inline_el(ins: &[Inline], id: &str, c: &Pc) -> AnyElement {
    let mut f = Flat::default();
    flatten(ins, St::default(), c, &mut f);
    if f.text.is_empty() { f.text.push(' '); }
    let st = StyledText::new(f.text).with_highlights(f.hl);
    if f.links.is_empty() { return st.into_any_element(); }
    let (ranges, hrefs): (Vec<_>, Vec<_>) = f.links.into_iter().unzip();
    let weak = c.weak.clone();
    InteractiveText::new(eid(id), st).on_click(ranges, move |ix, _w, cx| {
        if let Some(h) = hrefs.get(ix).cloned() { weak.update(cx, |t, cx| t.pv_link(h, cx)).ok(); }
    }).into_any_element()
}

pub(crate) fn placeholder(msg: String, c: &Pc) -> AnyElement {
    div().px_3().py_2().rounded(px(theme::CTRL)).border_1().border_color(c.p.border).bg(c.p.hover).text_xs().text_color(c.p.fg_dim).child(msg).into_any_element()
}

fn image_el(src: &str, alt: &str, c: &Pc) -> AnyElement {
    match nib_md::safe_local_path(&c.base, src) {
        Some(Resolved::Remote(u)) => placeholder(format!("remote image blocked: {u}"), c),
        Some(Resolved::Local(path)) => {
            if std::fs::metadata(&path).map(|m| m.len() > imgview::MAX_IMG_BYTES).unwrap_or(true) { return placeholder(format!("image too large or unreadable: {src}"), c); }
            let (w, h) = imgview::cached_dims(&path).map(|(w, h)| (w as f32, h as f32)).unwrap_or((320.0, 240.0));
            let k = (720.0 / w).min(1.0);
            let a = alt.to_string();
            let c2 = c.clone();
            img(path).w(px(w * k)).h(px(h * k)).object_fit(ObjectFit::Contain)
                .with_fallback(move || placeholder(format!("cannot decode image {a}"), &c2)).into_any_element()
        }
        None => placeholder(format!("image not shown (outside this folder or missing): {src}"), c),
    }
}

pub(crate) fn code_el(lang: &Option<String>, text: &str, id: &str, c: &Pc) -> AnyElement {
    const MAX_LINES: usize = 2000;
    let all: Vec<&str> = text.lines().collect();
    let shown = all.len().min(MAX_LINES);
    let copy = text.to_string();
    let head = h_flex().w_full().px_3().py_1().items_center().justify_between().border_b_1().border_color(c.p.border)
        .child(div().text_xs().text_color(c.p.fg_dim).child(lang.clone().unwrap_or_default()))
        .child(div().id(eid(&format!("{id}c"))).px_2().rounded(px(theme::CTRL)).text_xs().text_color(c.p.fg_dim).cursor_pointer().hover(|d| d.bg(c.p.border))
            .tooltip(crate::tip("Copy this code block to the clipboard")).on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))).child("Copy"));
    let mut lines: Vec<AnyElement> = all[..shown].iter().map(|l| div().whitespace_nowrap().min_h(px(18.)).child(if l.is_empty() { " ".to_string() } else { expand(l) }).into_any_element()).collect();
    if all.len() > shown { lines.push(div().text_color(c.p.fg_dim).child(format!("... {} more lines not shown", all.len() - shown)).into_any_element()); }
    v_flex().w_full().rounded(px(theme::CTRL + 2.0)).bg(c.p.hover).border_1().border_color(c.p.border).overflow_hidden()
        .child(head)
        .child(div().id(eid(&format!("{id}x"))).w_full().overflow_x_scroll().child(v_flex().p_3().font_family(theme::mono_font()).text_size(px(13.)).text_color(c.p.fg).children(lines)))
        .into_any_element()
}

fn table_el(align: &[Align], head: &[Vec<Inline>], rows: &[Vec<Vec<Inline>>], id: &str, c: &Pc) -> AnyElement {
    let widths = col_widths(head, rows, 7.5);
    let total: f32 = widths.iter().sum();
    let row = |cells: &[Vec<Inline>], r: usize, header: bool| {
        let mut h = h_flex().w(px(total)).flex_none().border_b_1().border_color(c.p.border)
            .when(header, |d| d.bg(c.p.hover).font_weight(FontWeight::BOLD));
        for (k, w) in widths.iter().enumerate() {
            let cell = cells.get(k).map(|c| c.as_slice()).unwrap_or(&[]);
            let mut d = div().w(px(*w)).flex_none().px_2().py_1().border_r_1().border_color(c.p.border).overflow_hidden();
            d = match align.get(k) { Some(Align::Center) => d.text_center(), Some(Align::Right) => d.text_right(), _ => d };
            h = h.child(d.child(inline_el(cell, &format!("{id}r{r}c{k}"), c)));
        }
        h
    };
    let mut body = v_flex().w(px(total)).flex_none().border_1().border_color(c.p.border).rounded(px(theme::CTRL)).overflow_hidden();
    if !head.is_empty() { body = body.child(row(head, 0, true)); }
    for (r, cells) in rows.iter().enumerate() { body = body.child(row(cells, r + 1, false)); }
    div().id(eid(&format!("{id}t"))).w_full().overflow_x_scroll().child(body).into_any_element()
}

fn blocks_el(bs: &[Block], id: &str, depth: usize, c: &Pc) -> AnyElement {
    v_flex().w_full().gap(px(10.)).children(bs.iter().enumerate().map(|(i, b)| block_el(b, &format!("{id}.{i}"), depth, c))).into_any_element()
}

fn block_el(b: &Block, id: &str, depth: usize, c: &Pc) -> AnyElement {
    let p = c.p;
    match b {
        Block::Heading { level, inlines, .. } => {
            let sz = match level { 1 => 30.0, 2 => 24.0, 3 => 20.0, 4 => 17.0, 5 => 15.0, _ => 14.0 };
            div().w_full().pt(px(if *level <= 2 { 10. } else { 4. })).pb(px(if *level <= 2 { 6. } else { 0. })).text_size(px(sz)).font_weight(FontWeight::BOLD).text_color(p.fg)
                .when(*level <= 2, |d| d.border_b_1().border_color(p.border))
                .child(inline_el(inlines, id, c)).into_any_element()
        }
        Block::Para { inlines, .. } => div().w_full().text_size(px(14.5)).line_height(relative(1.55)).text_color(p.fg).child(inline_el(inlines, id, c)).into_any_element(),
        Block::Code { lang, text, .. } if mermaid::is_mermaid_lang(lang) => mermaid::block_el(text, Some(c.ords.get(&(b as *const Block as usize)).copied().unwrap_or(usize::MAX)), id, 720.0, c),
        Block::Code { lang, text, .. } => code_el(lang, text, id, c),
        Block::Quote(inner) => h_flex().w_full().items_stretch().gap_3()
            .child(div().w(px(3.)).flex_none().rounded(px(2.)).bg(p.accent.opacity(0.7)))
            .child(div().flex_1().min_w_0().text_color(p.fg_dim).child(blocks_el(inner, id, depth + 1, c))).into_any_element(),
        Block::List { ordered, start, items, .. } => v_flex().w_full().gap(px(4.)).pl(px(if depth == 0 { 4. } else { 0. }))
            .children(items.iter().enumerate().map(|(i, it)| {
                let mark: AnyElement = match it.checked {
                    Some(on) => div().mt(px(3.)).size(px(14.)).flex_none().rounded(px(3.)).border_1().border_color(if on { p.accent } else { p.fg_dim })
                        .when(on, |d| d.bg(p.accent)).flex().items_center().justify_center().text_size(px(10.)).text_color(rgb(0xffffff)).child(if on { "\u{2713}" } else { "" }).into_any_element(),
                    None => div().w(px(if *ordered { 26. } else { 14. })).flex_none().text_size(px(14.5)).text_color(p.fg_dim).when(*ordered, |d| d.text_right()).child(marker(*ordered, *start, i, depth)).into_any_element(),
                };
                h_flex().w_full().items_start().gap_2().child(mark).child(div().flex_1().min_w_0().text_size(px(14.5)).text_color(p.fg).child(blocks_el(&it.blocks, &format!("{id}.{i}"), depth + 1, c)))
            })).into_any_element(),
        Block::Table { align, head, rows, .. } => table_el(align, head, rows, id, c),
        Block::Rule => div().w_full().h(px(1.)).my(px(6.)).bg(p.border).into_any_element(),
        Block::Image { src, alt, .. } => image_el(src, alt, c),
    }
}

impl Nib {
    /// A link was clicked: ask before opening (only http/https ever get here).
    pub(crate) fn pv_link(&mut self, url: String, cx: &mut Context<Self>) {
        if is_openable_url(&url) { self.dialog = Some(Dialog::Link(url)); }
        cx.notify();
    }

    /// Ids of the tabs on screen (the active tab of every pane).
    pub(crate) fn visible_ids(&self) -> Vec<u64> {
        let v: Vec<u64> = self.panes.groups.iter().filter_map(|g| g.active).collect();
        if v.is_empty() { self.tabs.get(self.active).map(|t| t.id).into_iter().collect() } else { v }
    }

    /// Whether the HTML preview of tab `i` should use the embedded webview (Preview/Split, not 'Simplified', WebView2 usable).
    pub(crate) fn wv_wanted(&self, i: usize) -> bool {
        let Some(t) = self.tabs.get(i) else { return false };
        views::preview_kind(&t.path) == Some(PKind::Html) && t.diff.is_none() && matches!(t.x.view, View::Text) && !matches!(t.buf, Buf::Err(_))
            && t.x.pmode != PMode::Source && !t.x.pv.simplified && webview::available().is_ok() && self.wv.unavailable().is_none()
    }

    /// Re-parse / re-read the preview of every visible tab when its text changed (debounced, off the UI thread).
    pub(crate) fn pv_tick(&mut self, cx: &mut Context<Self>) {
        for id in self.visible_ids() { self.pv_tick_tab(id, cx); }
    }

    fn pv_tick_tab(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(i) = self.tab_ix(id) else { return };
        let wv_mode = self.wv_wanted(i);
        let t = &mut self.tabs[i];
        let Some(kind) = views::preview_kind(&t.path).filter(|_| t.diff.is_none() && matches!(t.x.view, View::Text)) else { return };
        if t.x.pmode == PMode::Source || matches!(t.buf, Buf::Err(_)) { return; }
        let ver = buf_ver(&t.buf);
        if t.x.pv.ver == ver || t.x.pv.pending == Some(ver) { return; }
        t.x.pv.pending = Some(ver);
        let first = t.x.pv.doc.is_none() && t.x.pv.text.is_none();
        cx.spawn(async move |this, cx| {
            if !first { cx.background_executor().timer(std::time::Duration::from_millis(250)).await; }
            let Some((snap, v)) = this.update(cx, |t, _| t.tab_ix(id).and_then(|i| t.tabs[i].buf.snap().map(|s| (s, buf_ver(&t.tabs[i].buf))))).ok().flatten() else { return };
            let (doc, text) = cx.background_spawn(async move {
                let text = match snap {
                    Snap::Rope(r) => r.to_string(),
                    Snap::Map(d) => { let b = d.bytes(); String::from_utf8_lossy(&b[..b.len().min(nib_md::MAX_INPUT + 8)]).into_owned() }
                };
                match kind {
                    PKind::Md => (Some(nib_md::parse_markdown(&text)), None),
                    PKind::Html if !wv_mode => (Some(nib_md::parse_html(&text)), None),
                    PKind::Html | PKind::Mermaid => (None, Some(Arc::<str>::from(text))),
                }
            }).await;
            this.update(cx, |t, cx| {
                let Some(i) = t.tab_ix(id) else { return };
                let pv = &mut t.tabs[i].x.pv;
                pv.ver = v;
                pv.pending = None;
                if let Some(doc) = doc {
                    let n = doc.blocks.len();
                    let keep = pv.list.logical_scroll_top();
                    pv.lines = Arc::new(doc.blocks.iter().map(|b| b.line()).collect());
                    let doc = Arc::new(doc);
                    pv.ords = Arc::new(mermaid::collect_ords(&doc.blocks));
                    pv.doc = Some(doc);
                    pv.text = None;
                    pv.list.reset(n);
                    if n > 0 { pv.list.scroll_to(ListOffset { item_ix: keep.item_ix.min(n - 1), offset_in_item: keep.offset_in_item }); }
                    pv.sync_line.set(0);
                } else if let Some(text) = text {
                    pv.text = Some(text.clone());
                    pv.doc = None;
                    if kind == PKind::Html { t.wv.set_doc(id, text); }
                }
                cx.notify();
            }).ok();
        }).detach();
    }

    pub(crate) fn set_pmode(&mut self, m: PMode, cx: &mut Context<Self>) {
        if let Some(t) = self.tabs.get_mut(self.active) { t.x.pmode = m; }
        cx.notify();
    }

    /// Source | Preview | Split switch (and "Open in browser" for HTML) above the editor.
    pub(crate) fn preview_bar(&self, i: usize, kind: PKind, p: Palette, cx: &mut Context<Self>) -> Div {
        let Some(t) = self.tabs.get(i) else { return div() };
        let m = t.x.pmode;
        let seg = move |id: &'static str, label: &str, on: bool| {
            div().id(id).h(px(22.)).px_3().flex().items_center().rounded(px(theme::CTRL - 1.0)).text_xs().cursor_pointer()
                .text_color(if on { p.fg } else { p.fg_dim }).when(on, |d| d.bg(p.hover)).child(label.to_string())
        };
        let mut bar = h_flex().flex_none().gap_2().px_2().py(px(4.)).items_center().border_b_1().border_color(p.border)
            .child(h_flex().p(px(2.)).gap(px(2.)).rounded(px(theme::CTRL)).bg(p.editor).border_1().border_color(p.border)
                .child(seg("pm-src", "Source", m == PMode::Source).tooltip(crate::tip("Show only the file text")).on_click(cx.listener(|this, _, _, cx| this.set_pmode(PMode::Source, cx))))
                .child(seg("pm-prev", "Preview", m == PMode::Preview).tooltip(crate::tip("Show only the rendered preview")).on_click(cx.listener(|this, _, _, cx| this.set_pmode(PMode::Preview, cx))))
                .child(seg("pm-split", "Split", m == PMode::Split).tooltip(crate::tip("Show the file text and the rendered preview side by side")).on_click(cx.listener(|this, _, _, cx| this.set_pmode(PMode::Split, cx)))));
        if kind == PKind::Html && m != PMode::Source {
            let id = t.id;
            if self.wv.has_html(id) {
                let on = self.wv.scripts_on(id);
                bar = bar.child(small_btn("pm-js", if on { "Scripts: on" } else { "Run scripts" }, on, p).px_2().border_1().border_color(p.border)
                    .tooltip(|_, cx| cx.new(|_| Tip("Off by default. Runs this page's JavaScript in an isolated sandbox with no access to your files, but outbound network traffic cannot be fully ruled out.".into())).into())
                    .on_click(cx.listener(move |this, _, _, cx| this.wv_scripts_click(id, cx))));
            }
            if webview::available().is_ok() && self.wv.unavailable().is_none() {
                bar = bar.child(small_btn("pm-simple", "Simplified", t.x.pv.simplified, p).px_2().border_1().border_color(p.border)
                    .tooltip(|_, cx| cx.new(|_| Tip("Use the simplified built-in renderer instead of the embedded browser".into())).into())
                    .on_click(cx.listener(move |this, _, _, cx| this.wv_simplified_click(id, cx))));
            } else {
                let why = self.wv.unavailable().unwrap_or_default();
                bar = bar.child(div().text_xs().text_color(p.warn).child(format!("Simplified preview: {why}")));
            }
        }
        if kind == PKind::Html {
            bar = bar.child(small_btn("pm-browser", "Open in default browser", false, p).px_2().border_1().border_color(p.border).tooltip(crate::tip("Open this HTML file in your default web browser")).on_click(cx.listener(|this, _, _, cx| {
                let Some(t) = this.tabs.get(this.active) else { return };
                if !open_html_file(&t.path) { this.dialog = Some(Dialog::Msg("Open in browser".into(), "Could not open this file in the default browser.".into())); cx.notify(); }
            })));
        }
        if m != PMode::Source && t.x.pv.doc.as_ref().is_some_and(|d| d.truncated) {
            bar = bar.child(div().text_xs().text_color(p.warn).child("Preview truncated: only the first 5 MB is rendered"));
        }
        bar
    }

    /// The rendered document of tab `i`.
    pub(crate) fn preview_view(&self, i: usize, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let Some(t) = self.tabs.get(i) else { return div().into_any_element() };
        match views::preview_kind(&t.path) {
            Some(PKind::Mermaid) => return self.mermaid_tab_view(i, p, cx),
            Some(PKind::Html) => if let Some(h) = self.wv.html_view(t.id).filter(|_| !t.x.pv.simplified) { return self.wv_area(t.id, h); },
            _ => {}
        }
        let Some(doc) = t.x.pv.doc.clone() else { return div().flex_1().p_4().text_sm().text_color(p.fg_dim).child("Rendering...").into_any_element() };
        let pv = &t.x.pv;
        if t.x.pmode == PMode::Split && views::preview_kind(&t.path) == Some(PKind::Md) {
            let top = top_line(&t.scroll) + 1;
            if pv.sync_line.get() != top {
                pv.sync_line.set(top);
                pv.list.scroll_to(ListOffset { item_ix: block_for_line(&pv.lines, top as u32).min(doc.blocks.len().saturating_sub(1)), offset_in_item: px(0.) });
            }
        }
        if doc.blocks.is_empty() { return div().flex_1().p_4().text_sm().text_color(p.fg_dim).child("Nothing to preview").into_any_element(); }
        let c = Pc { p, base: t.path.parent().map(|d| d.to_path_buf()).unwrap_or_default(), weak: cx.entity().downgrade(), dark: self.mode.is_dark(), mmd: self.mmd.clone(), ords: pv.ords.clone() };
        let state = pv.list.clone();
        let l = list(state.clone(), move |ix, _w, _cx| {
            match doc.blocks.get(ix) {
                Some(b) => div().w_full().px(px(28.)).py(px(5.)).child(block_el(b, &format!("b{ix}"), 0, &c)).into_any_element(),
                None => div().into_any_element(),
            }
        }).size_full();
        div().relative().flex_1().min_w_0().min_h_0().bg(p.editor).child(l).child(Scrollbar::vertical(&state)).into_any_element()
    }
}


// ---------------- embedded webview glue (HTML preview) ----------------

impl Nib {
    /// A native webview paints above every GPUI element, so these hide it.
    fn overlay_open(&self) -> bool {
        self.menu.is_some() || self.col_menu.is_some() || self.tmenu.is_some() || self.lang_menu.is_some() || self.qs.is_some() || self.pui.menu.is_some() || self.dialog.is_some()
            || self.confirm.is_some() || self.conflict.is_some() || self.quit_confirm || self.find_open || self.bcard.is_some()
            || (self.git_root.is_some() && self.git_trust.is_none())
            || self.tabs.get(self.active).is_some_and(|t| t.diff.as_ref().is_some_and(|d| d.confirm.is_some()))
    }

    /// Frame prelude: wire the event channel, create the webviews the visible tabs need, feed the Mermaid renderer.
    pub(crate) fn wv_prepare(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(rx) = self.wv.take_rx() {
            cx.spawn(async move |this, cx| {
                while let Ok(ev) = rx.recv().await { if this.update(cx, |t, cx| t.wv_event(ev, cx)).is_err() { break; } }
            }).detach();
        }
        self.wv.capture(&*w);
        let vis = self.visible_ids();
        for &id in &vis {
            let Some(i) = self.tab_ix(id) else { continue };
            if !self.wv_wanted(i) || self.wv.has_html(id) || self.wv.is_pending(id) { continue; }
            if let Some(why) = self.wv.unavailable() { self.wv_fallback(i, why); continue; }
            let t = &self.tabs[i];
            let Some(doc) = t.x.pv.text.clone() else { continue }; // text not read yet (pv_tick); next frame
            let root = t.path.parent().map(|d| d.to_path_buf()).unwrap_or_default();
            self.wv.queue_html(id, root, doc, t.x.pv.scripts, &vis);
        }
        self.mmd_pump(cx);
        self.wv_run(cx);
    }

    /// Creating a WebView2 pumps Windows messages, so it runs from a task, outside any GPUI borrow.
    fn wv_run(&mut self, cx: &mut Context<Self>) {
        if !self.wv.claim_runner() { return; }
        let wv = self.wv.clone();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(2)).await;
                let Some(b) = wv.build_one() else { wv.release_runner(); break };
                if this.update(cx, |t, cx| t.wv_built(b, cx)).is_err() { wv.release_runner(); break; }
            }
        }).detach();
    }

    /// Show the simplified renderer for tab index `i` (no webview): re-parse next frame.
    fn wv_fallback(&mut self, i: usize, _why: String) {
        let t = &mut self.tabs[i];
        t.x.pv.ver = u64::MAX;
        t.x.pv.pending = None;
        t.x.pv.text = None;
    }

    fn wv_built(&mut self, b: webview::Built, cx: &mut Context<Self>) {
        match b {
            webview::Built::Html(id, Ok(())) => { let _ = id; cx.notify(); }
            webview::Built::Html(id, Err(e)) => {
                if let Some(i) = self.tab_ix(id) { self.wv_fallback(i, e.clone()); }
                if self.wv.unavailable().is_none() { self.dialog = Some(Dialog::Msg("HTML preview".into(), e)); } // transient (cap): tell the user
                cx.notify();
            }
            webview::Built::Engine(r) => self.mmd_engine_built(r, cx),
        }
    }

    /// Frame epilogue (cheap, `&self`): visibility, theme, closed tabs, and one more frame when a diagram was requested while drawing.
    pub(crate) fn wv_finish(&self, cx: &mut Context<Self>) {
        let live: Vec<u64> = self.tabs.iter().map(|t| t.id).collect();
        self.wv.finish_frame(&live, self.overlay_open(), self.mode.is_dark());
        if self.mmd.borrow().kick { cx.notify(); }
    }

    pub(crate) fn wv_event(&mut self, ev: webview::Ev, cx: &mut Context<Self>) {
        match ev {
            webview::Ev::Link(u) => if self.dialog.is_none() { self.pv_link(u, cx) },
            webview::Ev::Mmd(m) => self.mmd_ev(m, cx),
        }
    }

    /// The pane area that hosts the native webview of tab `id`: its bounds are pushed to the webview on every paint.
    fn wv_area(&self, id: u64, h: Rc<webview::Handle>) -> AnyElement {
        self.wv.mark_shown(id);
        div().relative().flex_1().min_w_0().min_h_0().bg(rgb(0xffffff))
            .child(canvas(|_, _, _| {}, move |b, _, w, _| {
                let s = w.scale_factor();
                let (x, y) = (f32::from(b.origin.x) * s, f32::from(b.origin.y) * s);
                let (bw, bh) = (f32::from(b.size.width) * s, f32::from(b.size.height) * s);
                h.place(x.round() as i32, y.round() as i32, bw.round().max(1.0) as u32, bh.round().max(1.0) as u32);
            }).absolute().size_full()).into_any_element()
    }

    /// "Run scripts" button: turning on asks first, turning off is immediate.
    pub(crate) fn wv_scripts_click(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.wv.scripts_on(id) { self.wv_set_scripts(id, false, cx); } else if self.wv.is_broad(id) { self.dialog = Some(Dialog::Msg("Run scripts".into(), webview::BROAD_MSG.into())); cx.notify(); } else { self.dialog = Some(Dialog::Scripts(id)); cx.notify(); }
    }

    pub(crate) fn wv_set_scripts(&mut self, id: u64, on: bool, cx: &mut Context<Self>) {
        if let Some(i) = self.tab_ix(id) { self.tabs[i].x.pv.scripts = on; }
        if let Err(e) = self.wv.set_scripts(id, on) { self.dialog = Some(Dialog::Msg("Run scripts".into(), e)); }
        cx.notify();
    }

    pub(crate) fn wv_simplified_click(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(i) = self.tab_ix(id) {
            let pv = &mut self.tabs[i].x.pv;
            pv.simplified = !pv.simplified;
            pv.ver = u64::MAX; // re-read in the other mode
            pv.pending = None;
            pv.doc = None;
            pv.text = None;
            if pv.simplified { self.wv.drop_html(id); }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn urls_only_http_and_single_argument_safe() {
        assert!(is_openable_url("https://example.com/a?b=c#d"));
        assert!(is_openable_url("HTTP://Example.com"));
        for bad in ["javascript:alert(1)", "file:///C:/x", "ftp://x.com", "mailto:a@b.c", "https://", "https:///x", "https://a b.com", "https://a.com/\"&calc", "https://a.com/x|y",
            "https://u:p@evil.com", "http://a.com/`x`", "https://a.com\n", "cmd /c start x", "docs/readme.md", "", "https://a.com/^x", "https://a.com/\\x"] {
            assert!(!is_openable_url(bad), "{bad:?}");
        }
        assert!(!is_openable_url(&format!("https://a.com/{}", "x".repeat(3000))));
    }

    #[test]
    fn plain_text_flattens() {
        let d = nib_md::parse_markdown("a **b** `c` [d](https://x.y) ![alt](i.png) ~~e~~");
        let Block::Para { inlines, .. } = &d.blocks[0] else { panic!() };
        assert_eq!(plain_text(inlines), "a b c d [alt] e");
    }

    #[test]
    fn table_widths_follow_content() {
        let d = nib_md::parse_markdown("| a | long header here |\n|---|---|\n| xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx | b |");
        let Block::Table { head, rows, .. } = &d.blocks[0] else { panic!() };
        let w = col_widths(head, rows, 7.5);
        assert_eq!(w.len(), 2);
        assert_eq!(w[0], 380.0);
        assert!(w[1] > 64.0 && w[1] < 380.0);
        assert!(col_widths(&[], &[], 7.5).is_empty());
    }

    #[test]
    fn markers() {
        assert_eq!(marker(true, 3, 1, 0), "4.");
        assert_eq!(marker(false, 1, 0, 0), "\u{2022}");
        assert_ne!(marker(false, 1, 0, 1), marker(false, 1, 0, 0));
    }

    #[test]
    fn scroll_sync_picks_block() {
        let lines = [1u32, 3, 0, 8, 20];
        assert_eq!(block_for_line(&lines, 1), 0);
        assert_eq!(block_for_line(&lines, 2), 0);
        assert_eq!(block_for_line(&lines, 3), 1);
        assert_eq!(block_for_line(&lines, 9), 3);
        assert_eq!(block_for_line(&lines, 500), 4);
        assert_eq!(block_for_line(&[], 5), 0);
    }

    #[test]
    fn big_markdown_parses_fast_and_truncates() {
        let src = "# T\n\n".to_string() + &"line of text with **bold** and a [link](https://a.b)\n\n".repeat(120_000);
        assert!(src.len() > nib_md::MAX_INPUT);
        let t = std::time::Instant::now();
        let d = nib_md::parse_markdown(&src);
        assert!(d.truncated && d.blocks.len() > 1000);
        assert!(t.elapsed().as_secs() < 5, "{:?}", t.elapsed());
    }
}
