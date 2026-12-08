//! Mermaid diagrams: ```mermaid fences in the Markdown preview and `.mmd` / `.mermaid` files.
//!
//! A native webview cannot live inside a scrolling GPUI list, so every diagram is rendered by ONE hidden webview
//! (see `webview.rs`: our own generated page, securityLevel strict, diagram text passed as data) which sends back a
//! PNG. Results are cached by hash(theme + source) and drawn as ordinary images. Without WebView2 the block shows
//! its source plus a hint (nothing is ever sent anywhere).
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    hash::{Hash, Hasher},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use nib_md::Block;

use super::*;
use crate::preview::{code_el, placeholder, Pc};
use crate::webview;

/// Diagrams rendered per document (the rest show their source).
pub const MAX_PER_DOC: usize = 8;
/// A diagram that has not come back after this long is reported as failed.
pub const TIMEOUT: Duration = Duration::from_secs(10);
/// How long the renderer may idle before its webview is destroyed again.
pub const IDLE: Duration = Duration::from_secs(60);
const CACHE_MAX: usize = 48;
const MAX_PNG: usize = 48 * 1024 * 1024;

pub fn is_mermaid_lang(lang: &Option<String>) -> bool { lang.as_deref().is_some_and(|l| l.eq_ignore_ascii_case("mermaid")) }

/// Cache key: hash of (theme, source with normalised line endings and trimmed ends).
pub fn key(dark: bool, src: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    dark.hash(&mut h);
    src.replace("\r\n", "\n").trim().hash(&mut h);
    h.finish()
}

/// Address of every top-level / nested mermaid fence of a document -> its ordinal (document order).
pub fn collect_ords(blocks: &[Block]) -> HashMap<usize, usize> {
    fn walk(bs: &[Block], out: &mut HashMap<usize, usize>) {
        for b in bs {
            match b {
                Block::Code { lang, .. } if is_mermaid_lang(lang) => { let n = out.len(); out.insert(b as *const Block as usize, n); }
                Block::Quote(inner) => walk(inner, out),
                Block::List { items, .. } => for it in items { walk(&it.blocks, out); },
                _ => {}
            }
        }
    }
    let mut m = HashMap::new();
    walk(blocks, &mut m);
    m
}

pub enum Done {
    Ok { img: Arc<Image>, png: Arc<Vec<u8>>, w: u32, h: u32 },
    Err(String),
}

#[derive(Clone, Debug)]
pub struct Job { pub id: u64, pub key: u64, pub text: String, pub dark: bool }

/// Render queue + results (pure bookkeeping; the webview side lives in `webview.rs`).
#[derive(Default)]
pub struct Cache {
    done: HashMap<u64, Done>,
    order: VecDeque<u64>,
    queue: VecDeque<Job>,
    pub inflight: Option<(Job, Instant)>,
    pub show_src: HashSet<u64>,
    /// A diagram was requested while drawing: the app must run another frame to start the renderer.
    pub kick: bool,
    /// The renderer could not be started (WebView2 failed): shown instead of a diagram.
    pub engine_err: Option<String>,
    seq: u64,
    /// Bumped whenever the renderer becomes idle (used to time out the idle shutdown).
    pub idle_gen: u64,
}

impl Cache {
    pub fn get(&self, key: u64) -> Option<&Done> { self.done.get(&key) }
    pub fn pending(&self, key: u64) -> bool { self.queue.iter().any(|j| j.key == key) || self.inflight.as_ref().is_some_and(|(j, _)| j.key == key) }
    pub fn wants_engine(&self) -> bool { !self.queue.is_empty() || self.inflight.is_some() }
    pub fn queue_len(&self) -> usize { self.queue.len() }

    /// Ask for a diagram (idempotent). Returns true when it was newly queued.
    pub fn want(&mut self, key: u64, text: &str, dark: bool) -> bool {
        if self.done.contains_key(&key) || self.pending(key) { return false; }
        self.seq += 1;
        self.queue.push_back(Job { id: self.seq, key, text: text.replace("\r\n", "\n").trim().to_string(), dark });
        self.kick = true;
        true
    }

    /// Start the next queued job (only when none is running).
    pub fn next_job(&mut self) -> Option<Job> {
        if self.inflight.is_some() { return None; }
        let j = self.queue.pop_front()?;
        self.inflight = Some((j.clone(), Instant::now()));
        Some(j)
    }

    fn put(&mut self, key: u64, d: Done) {
        if self.done.insert(key, d).is_none() { self.order.push_back(key); }
        while self.order.len() > CACHE_MAX {
            if let Some(old) = self.order.pop_front() { self.done.remove(&old); self.show_src.remove(&old); }
        }
    }

    /// Result of job `id` (stale ids, e.g. after a timeout, are ignored). Returns the finished key.
    pub fn finish(&mut self, id: u64, d: Done) -> Option<u64> {
        let key = match &self.inflight { Some((j, _)) if j.id == id => j.key, _ => return None };
        self.inflight = None;
        self.put(key, d);
        if self.queue.is_empty() { self.idle_gen += 1; }
        Some(key)
    }

    /// Everything waiting or running becomes an error (renderer died / never started).
    pub fn fail_all(&mut self, msg: &str) {
        let mut keys: Vec<u64> = self.queue.drain(..).map(|j| j.key).collect();
        if let Some((j, _)) = self.inflight.take() { keys.push(j.key); }
        for k in keys { self.put(k, Done::Err(msg.to_string())); }
        self.idle_gen += 1;
    }
}

/// Parse a renderer reply `{id, ok, w, h, png}` / `{id, ok:false, err}` / `{ready:true}`.
#[derive(Debug, PartialEq)]
pub enum Reply { Ready, Png { id: u64, w: u32, h: u32, bytes: Vec<u8> }, Err { id: u64, msg: String }, Junk }

pub fn parse_reply(s: &str) -> Reply {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(s) else { return Reply::Junk };
    if v.get("ready").and_then(|r| r.as_bool()) == Some(true) { return Reply::Ready; }
    let Some(id) = v.get("id").and_then(|i| i.as_u64()) else { return Reply::Junk };
    if v.get("ok").and_then(|o| o.as_bool()) == Some(true) {
        let (w, h) = (v.get("w").and_then(|x| x.as_u64()).unwrap_or(0) as u32, v.get("h").and_then(|x| x.as_u64()).unwrap_or(0) as u32);
        let Some(png) = v.get("png").and_then(|p| p.as_str()) else { return Reply::Err { id, msg: "renderer returned no image".into() } };
        if png.len() > MAX_PNG * 4 / 3 + 8 { return Reply::Err { id, msg: "diagram image is too large".into() }; }
        match webview::b64_decode(png) {
            Some(b) if b.starts_with(&[0x89, b'P', b'N', b'G']) && w > 0 && h > 0 => Reply::Png { id, w, h, bytes: b },
            _ => Reply::Err { id, msg: "renderer returned an invalid image".into() },
        }
    } else {
        Reply::Err { id, msg: v.get("err").and_then(|e| e.as_str()).unwrap_or("unknown error").chars().take(600).collect() }
    }
}

// ---------------- drawing ----------------

fn link_btn(id: String, label: &str, p: Palette) -> Stateful<Div> {
    div().id(ElementId::from(SharedString::from(id))).px_2().rounded(px(theme::CTRL)).text_xs().text_color(p.fg_dim).cursor_pointer().hover(|d| d.bg(p.border)).child(label.to_string())
}

/// One diagram block (Markdown fence or whole `.mmd` file). `ord`: ordinal in the document (None = always render, used for files).
pub fn block_el(src: &str, ord: Option<usize>, id: &str, max_w: f32, c: &Pc) -> AnyElement {
    let p = c.p;
    let src_trim = src.replace("\r\n", "\n").trim().to_string();
    let lang = Some("mermaid".to_string());
    if src_trim.is_empty() { return placeholder("empty mermaid diagram".into(), c); }
    let k = key(c.dark, &src_trim);
    let unavailable: Option<String> = webview::available().as_ref().err().map(|e| webview::missing_note(e)).or_else(|| c.mmd.borrow().engine_err.clone());
    if let Some(why) = unavailable {
        return v_flex().w_full().gap_1().child(code_el(&lang, &src_trim, id, c))
            .child(div().text_xs().text_color(p.warn).child(format!("Mermaid preview needs WebView2 ({why}). Install the Microsoft Edge WebView2 Runtime; Copy source is available above."))).into_any_element();
    }
    if ord.is_some_and(|o| o >= MAX_PER_DOC) {
        return v_flex().w_full().gap_1().child(code_el(&lang, &src_trim, id, c))
            .child(div().text_xs().text_color(p.fg_dim).child(format!("Only the first {MAX_PER_DOC} diagrams of a document are rendered."))).into_any_element();
    }
    let state = { let mut m = c.mmd.borrow_mut(); m.want(k, &src_trim, c.dark); m.show_src.contains(&k) };
    let weak = c.weak.clone();
    let copy = src_trim.clone();
    let head = |id: &str, extra: Vec<AnyElement>| {
        let (w1, w2) = (weak.clone(), weak.clone());
        let _ = w2;
        let mut r = h_flex().w_full().items_center().justify_between().child(div().text_xs().text_color(p.fg_dim).child("mermaid"));
        let mut btns = h_flex().gap_1();
        for e in extra { btns = btns.child(e); }
        btns = btns.child(link_btn(format!("{id}s"), if state { "Hide source" } else { "Show source" }, p).tooltip(crate::tip(if state { "Hide the Mermaid source under the diagram" } else { "Show the Mermaid source text under the diagram" })).on_click(move |_, _, cx| { w1.update(cx, |t, cx| t.mmd_toggle_src(k, cx)).ok(); }))
            .child(link_btn(format!("{id}cp"), "Copy source", p).tooltip(crate::tip("Copy the Mermaid source text to the clipboard")).on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))));
        r = r.child(btns);
        r
    };
    let frame = || v_flex().w_full().gap_2().p_2().rounded(px(theme::CTRL + 2.0)).border_1().border_color(p.border);
    let done = c.mmd.borrow();
    match done.get(k) {
        Some(Done::Ok { img: im, w, h, .. }) => {
            let (w, h) = (*w as f32, *h as f32);
            let kk = (max_w / w).min(1.0);
            let wk = weak.clone();
            let open = link_btn(format!("{id}o"), "Open large", p).tooltip(crate::tip("Open this diagram in its own tab at full size")).on_click(move |_, _, cx| { wk.update(cx, |t, cx| t.mmd_open_large(k, cx)).ok(); }).into_any_element();
            let mut f = frame().child(head(id, vec![open])).child(img(im.clone()).w(px(w * kk)).h(px(h * kk)).object_fit(ObjectFit::Contain).flex_none());
            if state { f = f.child(code_el(&lang, &src_trim, &format!("{id}x"), c)); }
            f.into_any_element()
        }
        Some(Done::Err(msg)) => frame().border_color(p.error.opacity(0.7)).child(head(id, vec![]))
            .child(div().text_xs().text_color(p.error).child(format!("Mermaid error: {msg}")))
            .child(code_el(&lang, &src_trim, &format!("{id}x"), c)).into_any_element(),
        None => {
            let mut f = frame().child(head(id, vec![])).child(div().h(px(48.)).flex().items_center().text_xs().text_color(p.fg_dim).child("Rendering diagram..."));
            if state { f = f.child(code_el(&lang, &src_trim, &format!("{id}x"), c)); }
            f.into_any_element()
        }
    }
}

impl Nib {
    fn mmd_relayout(&mut self) { for t in &self.tabs { t.x.pv.list.remeasure(); } }

    pub(crate) fn mmd_toggle_src(&mut self, key: u64, cx: &mut Context<Self>) {
        { let mut m = self.mmd.borrow_mut(); if !m.show_src.remove(&key) { m.show_src.insert(key); } }
        self.mmd_relayout();
        cx.notify();
    }

    /// Write the PNG below the (throw-away) WebView2 temp dir and open it in the image viewer (zoom / pan).
    pub(crate) fn mmd_open_large(&mut self, key: u64, cx: &mut Context<Self>) {
        let png = match self.mmd.borrow().get(key) { Some(Done::Ok { png, .. }) => png.clone(), _ => return };
        let dir = self.wv.dir().join("diagrams");
        let path = dir.join(format!("diagram-{key:016x}.png"));
        if std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, png.as_slice())).is_err() {
            self.dialog = Some(Dialog::Msg("Open large".into(), "Could not write the diagram image to the temporary folder.".into()));
            cx.notify();
            return;
        }
        self.open_image_tab(path, cx);
    }

    /// Frame prelude: start the renderer when diagrams are waiting, hand the next one to it.
    pub(crate) fn mmd_pump(&mut self, cx: &mut Context<Self>) {
        let (wants, kick) = { let mut m = self.mmd.borrow_mut(); let k = m.kick; m.kick = false; (m.wants_engine(), k) };
        let _ = kick;
        if !wants { return; }
        if !self.wv.engine_exists() {
            if let Some(why) = self.wv.unavailable() { self.mmd.borrow_mut().fail_all(&why); self.mmd.borrow_mut().engine_err = Some(why); self.mmd_relayout(); return; }
            self.wv.queue_engine();
            return;
        }
        self.mmd_dispatch(cx);
    }

    /// The renderer webview finished (or failed) starting.
    pub(crate) fn mmd_engine_built(&mut self, r: Result<(), String>, cx: &mut Context<Self>) {
        match r {
            Ok(()) => {
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(TIMEOUT).await;
                    this.update(cx, |t, cx| {
                        if t.wv.engine_exists() && !t.wv.engine_ready() {
                            t.wv.drop_engine();
                            let why = "the diagram renderer did not start in time".to_string();
                            { let mut m = t.mmd.borrow_mut(); m.fail_all(&why); }
                            t.mmd_relayout();
                            cx.notify();
                        }
                    }).ok();
                }).detach();
            }
            Err(e) => { let mut m = self.mmd.borrow_mut(); m.fail_all(&e); m.engine_err = Some(e); drop(m); self.mmd_relayout(); }
        }
        cx.notify();
    }

    fn mmd_dispatch(&mut self, cx: &mut Context<Self>) {
        if !self.wv.engine_ready() { return; }
        let Some(job) = self.mmd.borrow_mut().next_job() else { return };
        let msg = serde_json::json!({ "id": job.id, "text": job.text, "dark": job.dark, "scale": 2 }).to_string();
        if let Err(e) = self.wv.engine_post(&msg) {
            self.mmd.borrow_mut().finish(job.id, Done::Err(e));
            self.mmd_relayout();
            cx.notify();
            return;
        }
        let id = job.id;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TIMEOUT).await;
            this.update(cx, |t, cx| t.mmd_timeout(id, cx)).ok();
        }).detach();
    }

    fn mmd_timeout(&mut self, id: u64, cx: &mut Context<Self>) {
        let stuck = self.mmd.borrow().inflight.as_ref().is_some_and(|(j, _)| j.id == id);
        if !stuck { return; }
        self.mmd.borrow_mut().finish(id, Done::Err(format!("rendering timed out after {} s", TIMEOUT.as_secs())));
        self.wv.drop_engine(); // a stuck page is replaced by a fresh renderer for the next diagram
        self.mmd_relayout();
        cx.notify();
    }

    /// A message from the renderer page.
    pub(crate) fn mmd_ev(&mut self, m: String, cx: &mut Context<Self>) {
        match parse_reply(&m) {
            Reply::Ready => { self.wv.set_engine_ready(); self.mmd_dispatch(cx); }
            Reply::Png { id, w, h, bytes } => {
                let png = Arc::new(bytes);
                let img = Arc::new(Image::from_bytes(ImageFormat::Png, png.as_ref().clone()));
                self.mmd.borrow_mut().finish(id, Done::Ok { img, png, w, h });
                self.mmd_done(cx);
            }
            Reply::Err { id, msg } => { self.mmd.borrow_mut().finish(id, Done::Err(msg)); self.mmd_done(cx); }
            Reply::Junk => {}
        }
    }

    fn mmd_done(&mut self, cx: &mut Context<Self>) {
        self.mmd_relayout();
        self.mmd_dispatch(cx);
        let gen = { let m = self.mmd.borrow(); (!m.wants_engine()).then_some(m.idle_gen) };
        if let Some(g) = gen {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(IDLE).await;
                this.update(cx, |t, _| { let idle = { let m = t.mmd.borrow(); !m.wants_engine() && m.idle_gen == g }; if idle { t.wv.drop_engine(); } }).ok();
            }).detach();
        }
        cx.notify();
    }

    /// The Preview pane of a `.mmd` / `.mermaid` tab.
    pub(crate) fn mermaid_tab_view(&self, i: usize, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let Some(t) = self.tabs.get(i) else { return div().into_any_element() };
        let Some(text) = t.x.pv.text.clone() else { return div().flex_1().p_4().text_sm().text_color(p.fg_dim).child("Rendering...").into_any_element() };
        let c = Pc { p, base: Default::default(), weak: cx.entity().downgrade(), dark: self.mode.is_dark(), mmd: self.mmd.clone(), ords: Default::default() };
        div().id(("mmd-tab", i)).flex_1().min_w_0().min_h_0().bg(p.editor).overflow_y_scroll().p_4().child(block_el(&text, None, "mt", 1600.0, &c)).into_any_element()
    }
}

#[allow(dead_code)]
type Shared = Rc<RefCell<Cache>>;

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn key_depends_on_theme_and_source_not_on_whitespace_ends() {
        assert_eq!(key(true, "graph TD\nA-->B"), key(true, "graph TD\r\nA-->B\r\n"));
        assert_eq!(key(false, "  x\n"), key(false, "x"));
        assert_ne!(key(true, "a"), key(false, "a"));
        assert_ne!(key(true, "a"), key(true, "b"));
    }

    #[test]
    fn queue_dedups_and_runs_one_at_a_time() {
        let mut c = Cache::default();
        assert!(c.want(1, "a", true));
        assert!(!c.want(1, "a", true), "already queued");
        assert!(c.want(2, "b", true));
        assert!(c.kick && c.wants_engine() && c.queue_len() == 2);
        let j1 = c.next_job().unwrap();
        assert_eq!(j1.key, 1);
        assert!(c.next_job().is_none(), "only one in flight");
        assert!(!c.want(1, "a", true), "in flight");
        assert_eq!(c.finish(j1.id, Done::Err("x".into())), Some(1));
        assert!(matches!(c.get(1), Some(Done::Err(_))));
        assert!(!c.want(1, "a", true), "done");
        let j2 = c.next_job().unwrap();
        assert_eq!(j2.key, 2);
        assert_eq!(c.finish(j1.id, Done::Err("stale".into())), None, "stale id ignored");
        assert_eq!(c.finish(j2.id, Done::Err("y".into())), Some(2));
        assert!(!c.wants_engine());
    }

    #[test]
    fn fail_all_marks_queue_and_inflight() {
        let mut c = Cache::default();
        c.want(1, "a", false); c.want(2, "b", false); c.want(3, "c", false);
        c.next_job();
        c.fail_all("no renderer");
        assert!(!c.wants_engine());
        for k in 1..=3 { assert!(matches!(c.get(k), Some(Done::Err(m)) if m == "no renderer")); }
    }

    #[test]
    fn cache_is_bounded() {
        let mut c = Cache::default();
        for k in 0..(CACHE_MAX as u64 + 10) { c.want(k, "x", true); let j = c.next_job().unwrap(); c.finish(j.id, Done::Err("e".into())); }
        assert!(c.get(0).is_none() && c.get(9).is_none());
        assert!(c.get(CACHE_MAX as u64 + 9).is_some());
        assert!(c.order.len() <= CACHE_MAX);
    }

    #[test]
    fn finds_mermaid_fences_in_document_order_including_nested() {
        let d = nib_md::parse_markdown("# t\n\n```mermaid\ngraph TD\nA-->B\n```\n\n```rust\nfn main(){}\n```\n\n> ```Mermaid\n> pie\n> ```\n\n- item\n\n  ```mermaid\n  gantt\n  ```\n");
        let o = collect_ords(&d.blocks);
        assert_eq!(o.len(), 3);
        let mut v: Vec<usize> = o.values().copied().collect();
        v.sort();
        assert_eq!(v, vec![0, 1, 2]);
        let Block::Code { lang, .. } = &d.blocks[1] else { panic!("{:?}", d.blocks.len()) };
        assert!(is_mermaid_lang(lang) && o.get(&(&d.blocks[1] as *const Block as usize)) == Some(&0));
        assert!(!is_mermaid_lang(&Some("rust".into())) && !is_mermaid_lang(&None));
    }

    #[test]
    fn replies_parse() {
        assert_eq!(parse_reply("{\"ready\":true}"), Reply::Ready);
        assert_eq!(parse_reply("nope"), Reply::Junk);
        assert_eq!(parse_reply("{\"id\":3,\"ok\":false,\"err\":\"Parse error\"}"), Reply::Err { id: 3, msg: "Parse error".into() });
        let ok = parse_reply("{\"id\":4,\"ok\":true,\"w\":10,\"h\":20,\"png\":\"iVBORw0KGgo=\"}");
        assert_eq!(ok, Reply::Png { id: 4, w: 10, h: 20, bytes: vec![0x89, b'P', b'N', b'G', 13, 10, 26, 10] });
        assert!(matches!(parse_reply("{\"id\":5,\"ok\":true,\"w\":10,\"h\":20,\"png\":\"aGVsbG8=\"}"), Reply::Err { id: 5, .. }), "not a PNG");
        assert!(matches!(parse_reply("{\"id\":6,\"ok\":true,\"w\":0,\"h\":0,\"png\":\"iVBORw0KGgo=\"}"), Reply::Err { .. }));
    }
}
