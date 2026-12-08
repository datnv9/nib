//! GitLens-like blame: `git blame --porcelain` parsed into an interned commit table, inline line
//! annotation, optional gutter column and a hover card. Git runs only off the UI thread, only in trusted repos.
use super::*;
use std::{collections::HashMap, path::Path, time::Duration};

use crate::patch::{git_bytes, git_bytes_limited};

pub const MAX_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_LINES: usize = 50_000;
/// Minimum gap between the starts of two edit-driven blame runs of one tab.
pub const MIN_GAP: Duration = Duration::from_secs(4);
const RUN_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_OUT: usize = 64 << 20;

pub fn too_big(size: u64, lines: usize) -> bool { size > MAX_BYTES || lines > MAX_LINES }

/// Debounce `ms` stretched so that runs start at least `MIN_GAP` apart (`since` = time since the last start).
pub fn throttle_ms(ms: u64, since: Option<Duration>) -> u64 {
    match since { Some(d) if d < MIN_GAP => ms.max((MIN_GAP - d).as_millis() as u64), _ => ms }
}
pub const GUTTER_W: f32 = 244.0;
const CARD_W: f32 = 344.0;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Commit {
    pub hash: String,
    pub author: String,
    pub time: i64,
    pub summary: String,
    /// Path of the file at that commit (differs from the current one after a rename).
    pub file: String,
    pub uncommitted: bool,
    pub boundary: bool,
    /// 0..1, newer = higher (colours the age bar).
    pub age: f32,
}

impl Commit {
    pub fn short(&self) -> &str { &self.hash[..self.hash.len().min(7)] }
}

/// Per-line commit index into the interned table (one entry per commit, not per line).
#[derive(Default, Debug)]
pub struct Data { pub commits: Vec<Commit>, pub lines: Vec<u32> }

impl Data {
    pub fn at(&self, line: usize) -> Option<&Commit> {
        self.lines.get(line).and_then(|&c| self.commits.get(c as usize))
    }
    /// First line of a run of the same commit (label shown only there).
    pub fn first(&self, line: usize) -> bool { line == 0 || self.lines.get(line - 1) != self.lines.get(line) }
}

fn parse_header(l: &[u8]) -> Option<(&str, usize)> {
    if l.len() < 42 || l[40] != b' ' || !l[..40].iter().all(|b| b.is_ascii_hexdigit()) { return None; }
    let h = std::str::from_utf8(&l[..40]).ok()?;
    let mut it = std::str::from_utf8(&l[41..]).ok()?.split(' ');
    let _orig = it.next()?;
    let fin: usize = it.next()?.parse().ok()?;
    Some((h, fin))
}

/// Parses `git blame --porcelain` output. Metadata only follows the first line of each commit; later lines of
/// the same commit have just the header and the tab-prefixed content, so commits are interned by hash.
pub fn parse(out: &[u8]) -> Data {
    let mut d = Data::default();
    let mut ix: HashMap<String, u32> = HashMap::new();
    let (mut cur, mut pending): (usize, Option<(u32, usize)>) = (0, None);
    for l in out.split(|&b| b == b'\n') {
        if l.first() == Some(&b'\t') {
            if let Some((c, fl)) = pending.take() {
                if fl >= 1 { if d.lines.len() < fl { d.lines.resize(fl, u32::MAX); } d.lines[fl - 1] = c; }
            }
            continue;
        }
        if let Some((h, fl)) = parse_header(l) {
            let c = match ix.get(h) {
                Some(&c) => c,
                None => {
                    let c = d.commits.len() as u32;
                    let unc = h.bytes().all(|b| b == b'0');
                    d.commits.push(Commit { hash: h.to_string(), uncommitted: unc, author: if unc { "You".into() } else { String::new() }, summary: if unc { "Not committed yet".into() } else { String::new() }, ..Default::default() });
                    ix.insert(h.to_string(), c);
                    c
                }
            };
            cur = c as usize;
            pending = Some((c, fl));
            continue;
        }
        let Some(c) = d.commits.get_mut(cur) else { continue };
        let (k, v) = match l.iter().position(|&b| b == b' ') { Some(i) => (&l[..i], &l[i + 1..]), None => (l, &b""[..]) };
        if c.uncommitted { continue; }
        match k {
            b"author" => c.author = String::from_utf8_lossy(v).into_owned(),
            b"author-time" => c.time = std::str::from_utf8(v).ok().and_then(|s| s.parse().ok()).unwrap_or(0),
            b"summary" => c.summary = String::from_utf8_lossy(v).into_owned(),
            b"filename" => c.file = String::from_utf8_lossy(v).into_owned(),
            b"boundary" => c.boundary = true,
            _ => {}
        }
    }
    let (mut lo, mut hi) = (i64::MAX, i64::MIN);
    for c in d.commits.iter().filter(|c| !c.uncommitted) { lo = lo.min(c.time); hi = hi.max(c.time); }
    for c in d.commits.iter_mut() {
        c.age = if c.uncommitted || hi <= lo { 1.0 } else { c.time.saturating_sub(lo) as f32 / hi.saturating_sub(lo) as f32 };
    }
    d
}

/// `git blame` for `rel` (repo-relative, `/` separators). With `contents` the buffer is passed on stdin
/// (`--contents -`) so unsaved and new lines come back as uncommitted.
pub fn run(repo: &Path, rel: &str, contents: Option<&[u8]>) -> Result<Data, String> {
    let mut args = vec!["blame", "--porcelain"];
    if contents.is_some() { args.extend(["--contents", "-"]); }
    args.extend(["--", rel]);
    git_bytes_limited(repo, &args, contents, RUN_TIMEOUT, MAX_OUT).map(|o| parse(&o))
}

/// Full commit message (off the UI thread).
pub fn message(repo: &Path, hash: &str) -> Option<String> {
    if !is_hash(hash) { return None; }
    let o = git_bytes(repo, &["show", "-s", "--no-color", "--format=%B", hash], None).ok()?;
    Some(String::from_utf8_lossy(&o).trim().to_string())
}

fn skip_msg() -> String { format!("Blame skipped: file over {} MB / {}k lines", MAX_BYTES >> 20, MAX_LINES / 1000) }

pub fn is_hash(h: &str) -> bool { (7..=64).contains(&h.len()) && h.bytes().all(|b| b.is_ascii_hexdigit()) }

pub fn rel_time(now: i64, t: i64) -> String {
    let s = now.saturating_sub(t).max(0);
    let n = |v: i64, u: &str| format!("{v} {u}{} ago", if v == 1 { "" } else { "s" });
    if s < 45 { "just now".into() }
    else if s < 3600 { n((s / 60).max(1), "minute") }
    else if s < 86_400 { n(s / 3600, "hour") }
    else if s < 7 * 86_400 { n(s / 86_400, "day") }
    else if s < 30 * 86_400 { n(s / (7 * 86_400), "week") }
    else if s < 365 * 86_400 { n(s / (30 * 86_400), "month") }
    else { n(s / (365 * 86_400), "year") }
}

pub fn abs_time(t: i64) -> String {
    match chrono::DateTime::from_timestamp(t, 0) {
        Some(d) => d.with_timezone(&chrono::Local).format("%a, %d %b %Y, %H:%M").to_string(),
        None => String::new(),
    }
}

pub fn now() -> i64 { chrono::Utc::now().timestamp() }

pub fn inline_text(c: &Commit, now: i64) -> String {
    if c.uncommitted { return "Not committed yet".into(); }
    format!("{}, {} \u{2022} {}", c.author, rel_time(now, c.time), c.summary)
}

fn avatar_color(name: &str) -> Hsla {
    let h = name.bytes().fold(7u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
    hsla((h % 360) as f32 / 360.0, 0.45, 0.42, 1.0)
}

fn initial(name: &str) -> String { name.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "?".into()) }

/// Per-tab cache; `data` stays until a newer result arrives.
#[derive(Default)]
pub struct BlameState {
    pub data: Option<Arc<Data>>,
    /// A git job is running (waiting out the debounce or in git); further touches only mark `again`.
    pub running: bool,
    pub again: bool,
    pub skip: Option<String>,
    /// Bumped by every touch; a job's result is applied only if it still matches (otherwise it is stale).
    pub gen: u64,
    pub last_start: Option<std::time::Instant>,
}

impl BlameState {
    /// A touch arrived: invalidate in-flight results. Returns true if a job must be started now.
    pub fn touch(&mut self) -> bool {
        self.gen = self.gen.wrapping_add(1);
        if self.running { self.again = true; false } else { self.running = true; true }
    }
    /// Job snapshot taken: it covers everything touched so far.
    pub fn snapshot(&mut self) -> u64 { self.again = false; self.last_start = Some(std::time::Instant::now()); self.gen }
    /// Job done. Returns (apply result, rerun needed).
    pub fn finish(&mut self, job_gen: u64) -> (bool, bool) {
        self.running = false;
        (job_gen == self.gen, std::mem::take(&mut self.again))
    }
}

pub struct Card { pub line: usize, pub x: f32, pub y: f32, pub commit: Commit, pub copied: bool }

/// Bits of the row renderer, kept here so main.rs stays small.
pub fn gutter_cell(i: usize, c: &Commit, first: bool, now: i64, p: &Palette, weak: &WeakEntity<Nib>) -> Stateful<Div> {
    let bar = if c.uncommitted { p.warn } else { p.accent.opacity(0.18 + 0.82 * c.age) };
    let (w1, w2, w3) = (weak.clone(), weak.clone(), weak.clone());
    let (hash, file) = (c.hash.clone(), c.file.clone());
    let mut d = div().id(("bg", i)).w(px(GUTTER_W)).h_full().flex_none().flex().items_center().font_family(theme::ui_font()).text_size(px(11.5)).cursor_pointer()
        .child(div().w(px(3.)).h_full().flex_none().bg(bar))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_move(move |ev: &MouseMoveEvent, _, cx| { let pos = ev.position; w1.update(cx, |n, cx| n.blame_hover(i, pos, cx)).ok(); })
        .on_hover(move |on: &bool, _, cx| { if !*on { w2.update(cx, |n, cx| n.blame_leave(cx)).ok(); } })
        .on_click(move |_, _, cx| { let (h, f) = (hash.clone(), file.clone()); w3.update(cx, |n, cx| n.show_commit(&h, &f, cx)).ok(); });
    if first {
        d = d.child(div().w(px(96.)).flex_none().pl(px(6.)).truncate().text_color(p.fg).child(if c.uncommitted { "You".to_string() } else { c.author.clone() }))
            .child(div().w(px(84.)).flex_none().pl(px(4.)).truncate().text_color(p.fg_dim).child(if c.uncommitted { "Uncommitted".to_string() } else { rel_time(now, c.time) }))
            .child(div().flex_none().pl(px(4.)).font_family(theme::mono_font()).text_color(p.fg_dim.opacity(0.8)).child(if c.uncommitted { String::new() } else { c.short().to_string() }));
    }
    d
}

pub fn inline_label(i: usize, text: String, left: f32, p: &Palette, weak: &WeakEntity<Nib>) -> Stateful<Div> {
    let (w1, w2) = (weak.clone(), weak.clone());
    div().id(("bi", i)).absolute().top_0().h_full().left(px(left)).flex().items_center().px(px(4.)).whitespace_nowrap().italic().text_size(px(12.))
        .text_color(p.fg_dim.opacity(0.75)).child(text)
        .on_mouse_move(move |ev: &MouseMoveEvent, _, cx| { let pos = ev.position; w1.update(cx, |n, cx| n.blame_hover(i, pos, cx)).ok(); })
        .on_hover(move |on: &bool, _, cx| { if !*on { w2.update(cx, |n, cx| n.blame_leave(cx)).ok(); } })
}

impl Nib {
    pub fn blame_on(&self) -> bool { self.blame_inline || self.blame_gutter }

    /// Width reserved left of the line numbers.
    pub fn blame_w(&self) -> f32 { self.blame_w_for(self.active) }
    pub fn blame_w_for(&self, ti: usize) -> f32 {
        if self.blame_gutter && self.tabs.get(ti).is_some_and(|t| t.blame.data.is_some()) { GUTTER_W } else { 0.0 }
    }

    /// (Re)compute blame for the active tab in the background after `ms` (debounce; later calls supersede earlier ones).
    pub fn blame_touch(&mut self, ms: u64, edit: bool, cx: &mut Context<Self>) {
        if !self.blame_on() || self.git_trust != Some(true) { return; }
        let Some(repo) = self.git_root.clone() else { return };
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        if t.diff.is_some() { return; }
        let Ok(rel) = t.path.strip_prefix(&repo).map(|r| r.to_string_lossy().replace('\\', "/")) else { t.blame.data = None; return };
        let (size, lines) = match &t.buf { Buf::Map(d) => (d.size, if d.ready() { d.line_count() } else { 0 }), Buf::Edit(e) => (e.rope.len_bytes() as u64, e.rope.len_lines()), Buf::Err(_) => return };
        if let Buf::Edit(e) = &t.buf { if matches!(e.enc, buf::Enc::Utf16Le | buf::Enc::Utf16Be) { t.blame.data = None; t.blame.skip = Some("Blame: UTF-16 not supported".into()); return; } }
        if too_big(size, lines) { t.blame.data = None; t.blame.skip = Some(skip_msg()); return; }
        t.blame.skip = None;
        let delay = if edit { throttle_ms(ms, t.blame.last_start.map(|l| l.elapsed())) } else { ms };
        if !t.blame.touch() { return; }
        let tid = t.id;
        cx.spawn(async move |this, cx| {
            if delay > 0 { cx.background_executor().timer(Duration::from_millis(delay)).await; }
            // Snapshot the buffer after the debounce; re-check the size limits now (a paste may have grown it).
            let snap = this.update(cx, |n, _| {
                let t = n.tabs.iter_mut().find(|t| t.id == tid && t.diff.is_none())?;
                let (size, lines) = match &t.buf { Buf::Map(d) => (d.size, if d.ready() { d.line_count() } else { 0 }), Buf::Edit(e) => (e.rope.len_bytes() as u64, e.rope.len_lines()), Buf::Err(_) => (0, 0) };
                if too_big(size, lines) { t.blame.running = false; t.blame.data = None; t.blame.skip = Some(skip_msg()); return Some(None); }
                let g = t.blame.snapshot();
                Some(Some((g, match &t.buf { Buf::Edit(e) if e.dirty() => Some((e.rope.clone(), e.crlf, e.enc == buf::Enc::Utf8Bom)), _ => None })))
            }).ok().flatten();
            let Some(Some((job_gen, snap))) = snap else {
                this.update(cx, |n, cx| { if let Some(t) = n.tabs.iter_mut().find(|t| t.id == tid) { if t.blame.skip.is_none() { t.blame.running = false; } } cx.notify(); }).ok();
                return;
            };
            let t0 = std::time::Instant::now();
            let r = cx.background_spawn(async move {
                let bytes = snap.map(|(rope, crlf, bom)| {
                    let mut v: Vec<u8> = if bom { vec![0xEF, 0xBB, 0xBF] } else { vec![] };
                    for ch in rope.chunks() { if crlf && ch.contains('\n') { v.extend_from_slice(ch.replace('\n', "\r\n").as_bytes()); } else { v.extend_from_slice(ch.as_bytes()); } }
                    v
                });
                run(&repo, &rel, bytes.as_deref())
            }).await;
            if std::env::var_os("NIB_BLAME_LOG").is_some() { eprintln!("blame {} ms: {:?}", t0.elapsed().as_millis(), r.as_ref().map(|d| d.lines.len())); }
            this.update(cx, |n, cx| {
                let active_id = n.tabs.get(n.active).map(|a| a.id);
                if let Some(t) = n.tabs.iter_mut().find(|t| t.id == tid && t.diff.is_none()) {
                    let (apply, again) = t.blame.finish(job_gen);
                    if apply { match r { Ok(d) => t.blame.data = Some(Arc::new(d)), Err(_) => t.blame.data = None } }
                    if again && active_id == Some(tid) { n.blame_touch(50, true, cx); }
                }
                cx.notify();
            }).ok();
        }).detach();
    }

    pub fn blame_hover(&mut self, line: usize, pos: Point<Pixels>, cx: &mut Context<Self>) {
        self.bclose_seq += 1;
        if self.bcard.as_ref().is_some_and(|c| c.line == line) { return; }
        if self.bhover.is_some_and(|(l, _)| l == line) { self.bpos = pos; return; }
        self.bseq += 1;
        let seq = self.bseq;
        self.bhover = Some((line, seq));
        self.bpos = pos;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(300)).await;
            this.update(cx, |n, cx| {
                if n.bhover == Some((line, seq)) {
                    let b = n.tb();
                    let (x, y) = (f32::from(n.bpos.x - b.origin.x), f32::from(n.bpos.y - b.origin.y));
                    n.blame_open_card(line, x, y, cx);
                }
            }).ok();
        }).detach();
    }

    pub fn blame_leave(&mut self, cx: &mut Context<Self>) {
        self.bhover = None;
        self.blame_close_later(cx);
    }

    fn blame_close_later(&mut self, cx: &mut Context<Self>) {
        if self.bcard.is_none() { return; }
        self.bclose_seq += 1;
        let seq = self.bclose_seq;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(260)).await;
            this.update(cx, |n, cx| { if n.bclose_seq == seq && !n.bcard_hover && n.bhover.is_none() { n.bcard = None; cx.notify(); } }).ok();
        }).detach();
    }

    pub fn blame_dismiss(&mut self) { self.bcard = None; self.bhover = None; self.bcard_hover = false; }

    pub fn blame_open_card(&mut self, line: usize, x: f32, y: f32, cx: &mut Context<Self>) {
        let Some(t) = self.tab() else { return };
        let Some(c) = t.blame.data.as_ref().and_then(|d| d.at(line)).cloned() else { return };
        if !c.uncommitted && !self.bmsgs.contains_key(&c.hash) {
            if let Some(repo) = self.git_root.clone() {
                let h = c.hash.clone();
                cx.spawn(async move |this, cx| {
                    let h2 = h.clone();
                    let m = cx.background_spawn(async move { message(&repo, &h2) }).await;
                    this.update(cx, |n, cx| { if let Some(m) = m { n.bmsgs.insert(h, m); cx.notify(); } }).ok();
                }).detach();
            }
        }
        self.bcard = Some(Card { line, x, y, commit: c, copied: false });
        cx.notify();
    }

    pub fn copy_hash(&mut self, cx: &mut Context<Self>) {
        if let Some(c) = self.bcard.as_mut() { cx.write_to_clipboard(ClipboardItem::new_string(c.commit.hash.clone())); c.copied = true; }
        cx.notify();
    }

    pub fn show_commit(&mut self, hash: &str, file: &str, cx: &mut Context<Self>) {
        if hash.bytes().all(|b| b == b'0') { return; }
        let summary = self.bcard.as_ref().filter(|c| c.commit.hash == hash).map(|c| c.commit.summary.clone()).unwrap_or_default();
        self.blame_dismiss();
        self.open_commit_diff(hash.to_string(), file.to_string(), summary, cx);
    }

    /// Rounded hover card (avatar, author, dates, full hash, message, actions), positioned inside the editor body.
    pub fn blame_card(&self, p: Palette, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let card = self.bcard.as_ref()?;
        let c = &card.commit;
        let b = self.tb();
        let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
        let left = (card.x - 24.0).clamp(8.0, (w - CARD_W - 8.0).max(8.0));
        let flip = card.y > h * 0.5;
        let who = if c.uncommitted { "You".to_string() } else { c.author.clone() };
        let when = if c.uncommitted { "Not committed yet".to_string() } else { format!("{} ({})", abs_time(c.time), rel_time(now(), c.time)) };
        let msg = if c.uncommitted { "Uncommitted changes".to_string() } else { self.bmsgs.get(&c.hash).cloned().unwrap_or_else(|| c.summary.clone()) };
        let btn = move |id: &'static str, label: &str, primary: bool| {
            div().id(id).h(px(26.)).px_3().flex().flex_none().items_center().rounded(px(theme::CTRL)).text_xs().cursor_pointer().border_1()
                .border_color(if primary { p.accent } else { p.border })
                .when(primary, |d| d.bg(p.accent).text_color(rgb(0xffffff)))
                .when(!primary, |d| d.text_color(p.fg).hover(|d| d.bg(p.hover)))
                .child(label.to_string())
        };
        let mut el = v_flex().id("bcard").absolute().left(px(left)).w(px(CARD_W)).p_3().gap_2().rounded(px(RADIUS)).bg(p.panel).border_1().border_color(p.border).shadow_md()
            .font_family(theme::ui_font()).text_size(px(13.)).text_color(p.fg).cursor_default()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_hover(cx.listener(|n, on: &bool, _, cx| { n.bcard_hover = *on; if *on { n.bclose_seq += 1; } else { n.blame_close_later(cx); } }));
        el = if flip { el.bottom(px(h - card.y + 6.0)) } else { el.top(px(card.y + LINE_H * 0.5 + 6.0)) };
        el = el.child(h_flex().gap_3().items_center()
            .child(div().id("bc-avatar").tooltip(crate::tip(format!("Author: {who}"))).w(px(36.)).h(px(36.)).flex_none().rounded_full().bg(avatar_color(&who)).flex().items_center().justify_center().text_color(rgb(0xffffff)).font_weight(FontWeight::SEMIBOLD).child(initial(&who)))
            .child(v_flex().min_w_0().child(div().font_weight(FontWeight::SEMIBOLD).truncate().child(who)).child(div().id("bc-when").tooltip(crate::tip("When this line was last changed")).text_xs().text_color(p.fg_dim).child(when))))
            .child(div().h(px(1.)).w_full().bg(p.border))
            .child(v_flex().max_h(px(170.)).overflow_hidden().children(msg.lines().take(14).map(|l| div().min_h(px(9.)).child(l.to_string())).collect::<Vec<_>>()));
        if !c.uncommitted {
            let (h1, f1) = (c.hash.clone(), c.file.clone());
            el = el.child(h_flex().gap_2().items_center().child(div().id("bc-hash").tooltip(crate::tip("Full commit hash")).flex_1().min_w_0().truncate().font_family(theme::mono_font()).text_size(px(11.)).text_color(p.fg_dim).child(c.hash.clone())))
                .child(h_flex().gap_2()
                    .child(btn("bc-show", "Show commit", true).tooltip(crate::tip("Open this commit's changes to the file in a diff tab")).on_click(cx.listener(move |n, _, _, cx| n.show_commit(&h1, &f1, cx))))
                    .child(btn("bc-copy", if card.copied { "Copied" } else { "Copy hash" }, false).tooltip(crate::tip("Copy the full commit hash to the clipboard")).on_click(cx.listener(|n, _, _, cx| n.copy_hash(cx)))));
        }
        Some(el)
    }
}

#[cfg(test)]
mod tests {
    use super::{inline_text, message, parse, rel_time, run, throttle_ms, too_big, BlameState, Commit, MIN_GAP};
    use crate::patch::tests::Scratch;

    const A: &str = "1111111111111111111111111111111111111111";
    const B: &str = "2222222222222222222222222222222222222222";
    const Z: &str = "0000000000000000000000000000000000000000";

    fn meta(author: &str, time: i64, summary: &str, file: &str, boundary: bool) -> String {
        format!("author {author}\nauthor-mail <a@b>\nauthor-time {time}\nauthor-tz +0700\ncommitter x\ncommitter-time {time}\nsummary {summary}\n{}filename {file}\n", if boundary { "boundary\n" } else { "" })
    }

    #[test]
    fn groups_and_interning() {
        let s = format!("{A} 1 1 2\n{}\tone\n{A} 2 2\n\ttwo\n{B} 1 3 1\n{}\tthree\n{A} 3 4 1\n\tfour\n", meta("Ann", 1000, "first", "f.txt", false), meta("Bob", 2000, "second", "f.txt", false));
        let d = parse(s.as_bytes());
        assert_eq!(d.commits.len(), 2, "A is interned once");
        assert_eq!(d.lines, vec![0, 0, 1, 0]);
        assert_eq!(d.at(0).unwrap().author, "Ann");
        assert_eq!(d.at(2).unwrap().summary, "second");
        assert!(d.first(0) && !d.first(1) && d.first(2) && d.first(3));
        assert!(d.at(2).unwrap().age > d.at(0).unwrap().age, "newer is brighter");
        assert_eq!(d.at(0).unwrap().short(), "1111111");
    }

    #[test]
    fn boundary_uncommitted_unicode_rename() {
        let s = format!("{A} 1 1 1\n{}\ta\n{Z} 2 2 1\nauthor External file (--contents)\nauthor-time 5\nsummary Version of f.txt from f.txt\nfilename f.txt\n\tb\n{B} 3 3 1\n{}\tc\n",
            meta("Nguyễn Văn Á 日本", 1000, "đầu tiên ✓", "old name.txt", true), meta("Zoë", 3000, "move", "f.txt", false));
        let d = parse(s.as_bytes());
        let a = d.at(0).unwrap();
        assert!(a.boundary && a.author == "Nguyễn Văn Á 日本" && a.summary == "đầu tiên ✓" && a.file == "old name.txt");
        let u = d.at(1).unwrap();
        assert!(u.uncommitted && u.author == "You" && u.summary == "Not committed yet");
        assert_eq!(inline_text(u, 10), "Not committed yet");
        assert_eq!(d.at(2).unwrap().author, "Zoë");
    }

    #[test]
    fn content_may_look_like_header() {
        let s = format!("{A} 1 1 1\n{}\t{B} 9 9 9\n{A} 2 2 1\n\tauthor evil\n", meta("Ann", 1, "s", "f", false));
        let d = parse(s.as_bytes());
        assert_eq!((d.commits.len(), d.lines.clone()), (1, vec![0, 0]));
        assert_eq!(d.commits[0].author, "Ann");
    }

    #[test]
    fn relative_time() {
        let n = 10_000_000;
        let r = |s: i64| rel_time(n, n - s);
        assert_eq!(r(5), "just now");
        assert_eq!(r(-30), "just now");
        assert_eq!(r(60), "1 minute ago");
        assert_eq!(r(5 * 60), "5 minutes ago");
        assert_eq!(r(3600), "1 hour ago");
        assert_eq!(r(5 * 3600), "5 hours ago");
        assert_eq!(r(86400), "1 day ago");
        assert_eq!(r(3 * 86400), "3 days ago");
        assert_eq!(r(14 * 86400), "2 weeks ago");
        assert_eq!(r(95 * 86400), "3 months ago");
        assert_eq!(r(400 * 86400), "1 year ago");
        assert_eq!(r(900 * 86400), "2 years ago");
        let c = Commit { author: "Ann".into(), time: n - 95 * 86400, summary: "fix".into(), ..Default::default() };
        assert_eq!(inline_text(&c, n), "Ann, 3 months ago \u{2022} fix");
    }

    #[test]
    fn rel_time_extreme() {
        assert_eq!(rel_time(i64::MAX, i64::MIN), "292277026596 years ago".replace("292277026596", &(i64::MAX / (365 * 86_400)).to_string()));
        assert_eq!(rel_time(i64::MIN, i64::MAX), "just now");
        assert_eq!(rel_time(0, i64::MIN), format!("{} years ago", i64::MAX / (365 * 86_400)));
        let d = parse(format!("{A} 1 1 1\n{}\ta\n{B} 2 2 1\n{}\tb\n", meta("a", i64::MIN, "s", "f", false), meta("b", i64::MAX, "s", "f", false)).as_bytes());
        assert!(d.commits.iter().all(|c| c.age.is_finite()));
    }

    #[test]
    fn throttle_and_limits() {
        assert_eq!(throttle_ms(400, None), 400);
        assert_eq!(throttle_ms(400, Some(MIN_GAP * 2)), 400);
        assert_eq!(throttle_ms(400, Some(std::time::Duration::from_secs(1))), (MIN_GAP - std::time::Duration::from_secs(1)).as_millis() as u64);
        assert!(too_big(super::MAX_BYTES + 1, 1) && too_big(1, super::MAX_LINES + 1) && !too_big(10, 10));
    }

    #[test]
    fn generation_discards_stale_and_requeues() {
        let mut b = BlameState::default();
        assert!(b.touch(), "first touch starts a job");
        let g = b.snapshot();
        assert!(!b.touch(), "touch during a run only marks again");
        assert_eq!(b.finish(g), (false, true), "stale result dropped, rerun requested");
        assert!(b.touch());
        let g = b.snapshot();
        assert_eq!(b.finish(g), (true, false));
        assert!(!b.running);
    }

    #[test]
    fn contents_marks_unsaved_lines() {
        let s = Scratch::new("blame");
        let g = |a: &[&str]| crate::patch::tests::git(&s.0, a).unwrap();
        g(&["config", "user.email", "t@e.st"]);
        g(&["config", "user.name", "Tess Ter"]);
        std::fs::write(s.0.join("f.txt"), "a\nb\nc\n").unwrap();
        g(&["add", "."]);
        g(&["commit", "-q", "-m", "first commit"]);
        let d = run(&s.0, "f.txt", None).unwrap();
        assert_eq!(d.lines.len(), 3);
        assert!(d.commits.iter().all(|c| !c.uncommitted) && d.commits[0].author == "Tess Ter" && d.commits[0].summary == "first commit" && d.commits[0].boundary);
        // unsaved buffer: line 2 edited, line 4 new
        let d = run(&s.0, "f.txt", Some(b"a\nB\nc\nnew\n")).unwrap();
        assert_eq!(d.lines.len(), 4);
        assert!(!d.at(0).unwrap().uncommitted && d.at(1).unwrap().uncommitted && !d.at(2).unwrap().uncommitted && d.at(3).unwrap().uncommitted);
        // rename keeps history, filename = path at the commit
        g(&["mv", "f.txt", "g.txt"]);
        g(&["commit", "-q", "-m", "rename"]);
        let d = run(&s.0, "g.txt", None).unwrap();
        assert_eq!(d.commits.len(), 1);
        assert_eq!(d.commits[0].file, "f.txt");
        // not tracked -> error
        std::fs::write(s.0.join("n.txt"), "x\n").unwrap();
        assert!(run(&s.0, "n.txt", None).is_err());
        assert!(message(&s.0, &d.commits[0].hash).unwrap().contains("first commit"));
        assert!(message(&s.0, "--output=x").is_none());
    }
}
