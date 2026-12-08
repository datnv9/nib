//! Integrated terminal panel: alacritty_terminal (ConPTY) + GPUI rendering. Wakes on pty events only.
use std::{borrow::Cow, ops::Range, path::{Path, PathBuf}, sync::{atomic::{AtomicBool, Ordering}, Arc, OnceLock}, time::Duration};
use alacritty_terminal::{
    event::{Event, EventListener, WindowSize},
    event_loop::{EventLoop, EventLoopSender, Msg},
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    sync::FairMutex,
    term::{cell::Flags, Config, Term, TermMode},
    tty::{self, Options, Shell},
    vte::ansi::{Color, CursorShape},
};
use gpui_kit::component::h_flex;
use gpui_kit::*;
use crate::theme::{self, Palette, GAP};
use crate::Nib;

pub const LH: f32 = 18.0;
pub const FONT: f32 = 13.0;
const HEAD: f32 = 28.0;
const PADX: f32 = 8.0;
const PADY: f32 = 4.0;

#[link(name = "kernel32")]
extern "system" { fn SetConsoleCtrlHandler(handler: *const (), add: i32) -> i32; }

enum Ev { Wake, Exit }

#[derive(Clone)]
pub struct Proxy { tx: async_channel::Sender<Ev>, woke: Arc<AtomicBool>, sender: Arc<OnceLock<EventLoopSender>> }
impl EventListener for Proxy {
    fn send_event(&self, e: Event) {
        match e {
            Event::PtyWrite(s) => { if let Some(sn) = self.sender.get() { let _ = sn.send(Msg::Input(Cow::Owned(s.into_bytes()))); } }
            Event::Wakeup | Event::Bell | Event::Title(_) | Event::ResetTitle => { if !self.woke.swap(true, Ordering::AcqRel) { let _ = self.tx.try_send(Ev::Wake); } }
            Event::ChildExit(_) | Event::Exit => { let _ = self.tx.try_send(Ev::Exit); }
            _ => {}
        }
    }
}

struct Size { cols: usize, lines: usize }
impl Dimensions for Size {
    fn total_lines(&self) -> usize { self.lines }
    fn screen_lines(&self) -> usize { self.lines }
    fn columns(&self) -> usize { self.cols }
}

pub struct TermPanel {
    term: Arc<FairMutex<Term<Proxy>>>,
    sender: Arc<OnceLock<EventLoopSender>>,
    woke: Arc<AtomicBool>,
    rx: Option<async_channel::Receiver<Ev>>,
    pub pid: u32,
    pub id: u64,
    cols: usize,
    lines: usize,
    pub shell: String,
    job: isize,
    dead: bool,
    scroll_acc: f32,
}

/// Absolute path of the shell (resolved by us: no CWD / exe-dir lookup) and its args.
fn default_shell() -> (PathBuf, Vec<String>) {
    if let Some(p) = crate::sys::find_exe("pwsh.exe") { return (p, vec!["-NoLogo".into()]); }
    let ps = crate::sys::sys32().join(r"WindowsPowerShell\v1.0\powershell.exe");
    if ps.is_file() { return (ps, vec!["-NoLogo".into()]); }
    (crate::sys::sys32().join("cmd.exe"), vec![])
}

// Job object with kill-on-close: the whole shell tree dies with the job, no PID reuse races.
extern "system" {
    fn CreateJobObjectW(attrs: *const u8, name: *const u16) -> isize;
    fn SetInformationJobObject(job: isize, class: i32, info: *const u8, len: u32) -> i32;
    fn AssignProcessToJobObject(job: isize, process: isize) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
    fn CloseHandle(h: isize) -> i32;
    fn TerminateJobObject(job: isize, code: u32) -> i32;
}

fn job_for(pid: u32) -> isize {
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job == 0 { return 0; }
        // JOBOBJECT_EXTENDED_LIMIT_INFORMATION (144 bytes on x64): LimitFlags at offset 16.
        let mut info = [0u64; 18];
        info[2] = 0x2000; // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        let ok = SetInformationJobObject(job, 9, info.as_ptr() as *const u8, 144) != 0;
        // PROCESS_SET_QUOTA | PROCESS_TERMINATE
        let p = OpenProcess(0x0100 | 0x0001, 0, pid);
        let ok = ok && p != 0 && AssignProcessToJobObject(job, p) != 0;
        if p != 0 { CloseHandle(p); }
        if !ok { CloseHandle(job); return 0; }
        job
    }
}

impl TermPanel {
    pub fn spawn(cwd: Option<&Path>, cols: usize, lines: usize, cw: f32, id: u64) -> Result<Self, String> {
        let (tx, rx) = async_channel::unbounded();
        let woke = Arc::new(AtomicBool::new(false));
        let sender = Arc::new(OnceLock::new());
        let proxy = Proxy { tx, woke: woke.clone(), sender: sender.clone() };
        let size = Size { cols, lines };
        let term = Arc::new(FairMutex::new(Term::new(Config::default(), &size, proxy.clone())));
        let (shp, args) = default_shell();
        let sh = shp.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        // Program is not quoted by alacritty: quote the absolute path ourselves.
        let opts = Options { shell: Some(Shell::new(format!("\"{}\"", shp.display()), args)), working_directory: cwd.map(|p| p.to_path_buf()), drain_on_exit: true, env: Default::default(), escape_args: false };
        let ws = WindowSize { num_lines: lines as u16, num_cols: cols as u16, cell_width: cw as u16, cell_height: LH as u16 };
        // A parent that ignored Ctrl+C would pass that on to the shell and make ^C a no-op; re-enable it.
        unsafe { SetConsoleCtrlHandler(std::ptr::null(), 0); }
        let pty = tty::new(&opts, ws, id).map_err(|e| e.to_string())?;
        let pid = pty.child_watcher().pid().map(|p| p.get()).unwrap_or(0);
        let job = if pid != 0 { job_for(pid) } else { 0 };
        let el = EventLoop::new(term.clone(), proxy, pty, opts.drain_on_exit, false).map_err(|e| e.to_string())?;
        let _ = sender.set(el.channel());
        let _ = el.spawn();
        Ok(Self { term, sender, woke, rx: Some(rx), pid, id, cols, lines, shell: sh, job, dead: false, scroll_acc: 0.0 })
    }

    pub fn send(&self, b: Vec<u8>) {
        if let Some(s) = self.sender.get() { let _ = s.send(Msg::Input(Cow::Owned(b))); }
    }

    pub fn resize(&mut self, cols: usize, lines: usize, cw: f32) {
        if cols == self.cols && lines == self.lines { return; }
        self.cols = cols; self.lines = lines;
        self.term.lock().resize(Size { cols, lines });
        if let Some(s) = self.sender.get() { let _ = s.send(Msg::Resize(WindowSize { num_lines: lines as u16, num_cols: cols as u16, cell_width: cw as u16, cell_height: LH as u16 })); }
    }

    /// Stop the event loop and kill the whole child tree (by saved PID).
    pub fn kill(&mut self, wait: bool) {
        if let Some(s) = self.sender.get() { let _ = s.send(Msg::Shutdown); }
        if self.dead || self.pid == 0 { return; }
        self.dead = true;
        if self.job != 0 {
            unsafe { TerminateJobObject(self.job, 1); CloseHandle(self.job); }
            self.job = 0;
            return;
        }
        // Fallback when the job could not be created: taskkill by absolute path.
        let pid = self.pid.to_string();
        let run = move || {
            use std::os::windows::process::CommandExt;
            let _ = std::process::Command::new(crate::sys::sys32().join("taskkill.exe")).args(["/PID", &pid, "/T", "/F"]).creation_flags(0x0800_0000)
                .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
        };
        if wait { run(); } else { std::thread::spawn(run); }
    }

    pub fn selection_text(&self) -> Option<String> { self.term.lock().selection_to_string().filter(|s| !s.is_empty()) }
    pub fn clear_selection(&self) { self.term.lock().selection = None; }
    pub fn scroll(&self, s: Scroll) { self.term.lock().scroll_display(s); }
    pub fn bracketed(&self) -> bool { self.term.lock().mode().contains(TermMode::BRACKETED_PASTE) }
    pub fn app_cursor(&self) -> bool { self.term.lock().mode().contains(TermMode::APP_CURSOR) }

    pub fn paste(&self, s: &str) {
        // ESC is dropped so pasted text cannot end bracketed paste early or inject control sequences.
        let s = s.replace('\x1b', "").replace("\r\n", "\r").replace('\n', "\r");
        let mut v = Vec::new();
        if self.bracketed() { v.extend_from_slice(b"\x1b[200~"); v.extend_from_slice(s.as_bytes()); v.extend_from_slice(b"\x1b[201~"); } else { v.extend_from_slice(s.as_bytes()); }
        self.scroll(Scroll::Bottom);
        self.send(v);
    }

    /// Plain screen text (test hook).
    #[cfg(feature = "testhooks")]
    pub fn dump(&self) -> String {
        let t = self.term.lock();
        let g = t.grid();
        let mut out = String::new();
        for l in 0..g.screen_lines() {
            let mut line = String::new();
            for c in 0..g.columns() { line.push(g[Point::new(Line(l as i32), Column(c))].c); }
            out.push_str(line.trim_end()); out.push('\n');
        }
        out
    }

    fn cell_at(&self, x: f32, y: f32, cw: f32) -> (Point, Side) {
        let t = self.term.lock();
        let off = t.grid().display_offset() as i32;
        let (cx, cy) = (x / cw, (y / LH).floor());
        let col = (cx.floor().max(0.0) as usize).min(self.cols.saturating_sub(1));
        let row = (cy.max(0.0) as i32).min(self.lines as i32 - 1);
        (Point::new(Line(row - off), Column(col)), if cx - cx.floor() < 0.5 { Side::Left } else { Side::Right })
    }

    pub fn sel_start(&self, x: f32, y: f32, cw: f32, clicks: usize) {
        let (pt, side) = self.cell_at(x, y, cw);
        let ty = match clicks { 1 => SelectionType::Simple, 2 => SelectionType::Semantic, _ => SelectionType::Lines };
        self.term.lock().selection = Some(Selection::new(ty, pt, side));
    }
    pub fn sel_update(&self, x: f32, y: f32, cw: f32) {
        let (pt, side) = self.cell_at(x, y, cw);
        if let Some(s) = self.term.lock().selection.as_mut() { s.update(pt, side); }
    }
}

// ---------------- colours ----------------
fn ansi16(dark: bool) -> [u32; 16] {
    if dark { [0x000000, 0xcd3131, 0x0dbc79, 0xe5e510, 0x2472c8, 0xbc3fbc, 0x11a8cd, 0xe5e5e5, 0x666666, 0xf14c4c, 0x23d18b, 0xf5f543, 0x3b8eea, 0xd670d6, 0x29b8db, 0xe5e5e5] }
    else { [0x000000, 0xcd3131, 0x00bc00, 0x949800, 0x0451a5, 0xbc05bc, 0x0598bc, 0x555555, 0x666666, 0xcd3131, 0x14ce14, 0xb5ba00, 0x0451a5, 0xbc05bc, 0x0598bc, 0xa5a5a5] }
}
fn hx(v: u32) -> Hsla { rgb(v).into() }

struct Colors { dark: bool, fg: Hsla, bg: Hsla }
impl Colors {
    fn resolve(&self, c: Color) -> Hsla {
        let t = ansi16(self.dark);
        match c {
            Color::Spec(r) => hx(((r.r as u32) << 16) | ((r.g as u32) << 8) | r.b as u32),
            Color::Indexed(i) => {
                let i = i as u32;
                if i < 16 { hx(t[i as usize]) }
                else if i < 232 { let v = i - 16; let l = |n: u32| if n == 0 { 0 } else { 55 + 40 * n }; hx((l(v / 36) << 16) | (l((v / 6) % 6) << 8) | l(v % 6)) }
                else { let g = 8 + 10 * (i - 232); hx((g << 16) | (g << 8) | g) }
            }
            Color::Named(n) => {
                let i = n as usize;
                match i {
                    0..=15 => hx(t[i]),
                    256 | 258 | 267 => self.fg,
                    257 => self.bg,
                    259..=266 => hx(t[i - 259]).opacity(0.6),
                    _ => self.fg.opacity(0.6),
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Sty { fg: Hsla, bg: Hsla, bold: bool, ul: bool, it: bool, dim: bool }

impl TermPanel {
    /// One element per screen row (colours, bold/inverse/underline, selection, cursor).
    fn rows(&self, p: &Palette, dark: bool, focused: bool) -> Vec<AnyElement> {
        let col = Colors { dark, fg: p.fg, bg: p.panel };
        let t = self.term.lock();
        let c = t.renderable_content();
        let off = c.display_offset as i32;
        let cur = c.cursor.point;
        let show_cursor = off == 0 && c.mode.contains(TermMode::SHOW_CURSOR) && c.cursor.shape != CursorShape::Hidden;
        let sel = c.selection;
        let mut texts: Vec<String> = vec![String::new(); self.lines];
        let mut runs: Vec<Vec<(Range<usize>, Option<Sty>)>> = vec![vec![]; self.lines];
        for ic in c.display_iter {
            let row = ic.point.line.0 + off;
            if row < 0 || row as usize >= self.lines { continue; }
            let row = row as usize;
            let cell = ic.cell;
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) { continue; }
            let (mut fg, mut bg) = (col.resolve(cell.fg), col.resolve(cell.bg));
            if cell.flags.contains(Flags::INVERSE) { std::mem::swap(&mut fg, &mut bg); }
            let is_cur = show_cursor && ic.point == cur;
            let is_sel = sel.map(|s| s.contains(ic.point)).unwrap_or(false);
            if is_sel { bg = p.selection; }
            if is_cur { if focused { bg = col.fg; fg = col.bg; } else { bg = col.fg.opacity(0.35); } }
            let sty = Sty { fg, bg, bold: cell.flags.intersects(Flags::BOLD), ul: cell.flags.intersects(Flags::ALL_UNDERLINES), it: cell.flags.contains(Flags::ITALIC), dim: cell.flags.contains(Flags::DIM) };
            let plain = fg == col.fg && bg == col.bg && !sty.bold && !sty.ul && !sty.it && !sty.dim;
            let ch = if cell.c == '\0' || cell.flags.contains(Flags::HIDDEN) { ' ' } else { cell.c };
            let s = &mut texts[row];
            let start = s.len();
            s.push(ch);
            let rs = &mut runs[row];
            let v = if plain { None } else { Some(sty) };
            match rs.last_mut() { Some((r, st)) if *st == v => r.end = s.len(), _ => rs.push((start..s.len(), v)) }
        }
        texts.into_iter().zip(runs).map(|(text, rs)| {
            let hs: Vec<(Range<usize>, HighlightStyle)> = rs.into_iter().filter_map(|(r, s)| s.map(|s| (r, HighlightStyle {
                color: Some(s.fg), background_color: (s.bg != col.bg).then_some(s.bg),
                font_weight: s.bold.then_some(FontWeight::BOLD), font_style: s.it.then_some(FontStyle::Italic),
                underline: s.ul.then(|| UnderlineStyle { thickness: px(1.), color: Some(s.fg), wavy: false }),
                fade_out: s.dim.then_some(0.4), ..Default::default()
            }))).collect();
            div().h(px(LH)).flex_none().whitespace_nowrap().overflow_hidden().child(StyledText::new(text).with_highlights(hs)).into_any_element()
        }).collect()
    }
}

// ---------------- keyboard ----------------
fn key_bytes(k: &Keystroke, app_cursor: bool) -> Option<Vec<u8>> {
    let m = &k.modifiers;
    let key = k.key.as_str();
    let md = 1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.control as u8;
    let csi = |c: &str| -> Vec<u8> {
        if md > 1 { format!("\x1b[1;{md}{c}").into_bytes() } else if app_cursor { format!("\x1bO{c}").into_bytes() } else { format!("\x1b[{c}").into_bytes() }
    };
    let tilde = |n: u8| -> Vec<u8> { if md > 1 { format!("\x1b[{n};{md}~").into_bytes() } else { format!("\x1b[{n}~").into_bytes() } };
    Some(match key {
        "up" => csi("A"), "down" => csi("B"), "right" => csi("C"), "left" => csi("D"),
        "home" => csi("H"), "end" => csi("F"),
        "pageup" => tilde(5), "pagedown" => tilde(6), "delete" => tilde(3), "insert" => tilde(2),
        "enter" => b"\r".to_vec(),
        "tab" => if m.shift { b"\x1b[Z".to_vec() } else { b"\t".to_vec() },
        "backspace" => if m.alt { b"\x1b\x7f".to_vec() } else if m.control { vec![0x08] } else { vec![0x7f] },
        "escape" => vec![0x1b],
        "space" if m.control => vec![0],
        "f1" => b"\x1bOP".to_vec(), "f2" => b"\x1bOQ".to_vec(), "f3" => b"\x1bOR".to_vec(), "f4" => b"\x1bOS".to_vec(),
        "f5" => tilde(15), "f6" => tilde(17), "f7" => tilde(18), "f8" => tilde(19), "f9" => tilde(20), "f10" => tilde(21), "f11" => tilde(23), "f12" => tilde(24),
        _ => {
            if m.control && !m.alt {
                let c = key.chars().next()?;
                if key.chars().count() == 1 {
                    match c { 'a'..='z' => return Some(vec![c as u8 - b'a' + 1]), '['=> return Some(vec![0x1b]), '\\' => return Some(vec![0x1c]), ']' => return Some(vec![0x1d]), '^' | '6' => return Some(vec![0x1e]), '_' | '-' => return Some(vec![0x1f]), _ => {} }
                }
                return None;
            }
            if m.platform { return None; }
            let s = k.key_char.as_deref()?;
            if s.is_empty() || s.chars().any(|c| c.is_control()) { return None; }
            let mut v = Vec::new();
            if m.alt { v.push(0x1b); }
            v.extend_from_slice(s.as_bytes());
            v
        }
    })
}

// ---------------- Nib integration ----------------
impl Nib {
    pub fn term_dims(&self) -> (usize, usize) {
        let vw = if self.vp_w > 0.0 { self.vp_w } else { 1200.0 };
        let width = vw - GAP * 3.0 - self.sidebar_w - 2.0 - 2.0 * PADX;
        let height = self.term_h - 2.0 - HEAD - 2.0 * PADY;
        (((width / self.tcw).floor() as usize).clamp(20, 500), ((height / LH).floor() as usize).clamp(2, 200))
    }

    pub fn term_toggle(&mut self, cx: &mut Context<Self>) {
        if self.term_open {
            self.term_open = false; self.term_focus = false;
        } else {
            self.term_open = true; self.term_focus = true;
            if self.term.is_none() { self.term_start(cx); }
        }
        cx.notify();
    }

    fn term_start(&mut self, cx: &mut Context<Self>) { self.term_start_in(None, cx) }

    /// Open the terminal panel in `dir` (an already validated folder). A running terminal session is replaced.
    pub fn term_open_in(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        if let Some(mut p) = self.term.take() { p.kill(false); }
        self.term_open = true; self.term_focus = true;
        self.term_start_in(Some(dir), cx);
        cx.notify();
    }

    fn term_start_in(&mut self, dir: Option<PathBuf>, cx: &mut Context<Self>) {
        self.term_seq += 1;
        let id = self.term_seq;
        let (cols, lines) = self.term_dims();
        let cwd = dir.or_else(|| self.root.clone()).or_else(|| std::env::current_dir().ok());
        match TermPanel::spawn(cwd.as_deref(), cols, lines, self.tcw, id) {
            Ok(mut p) => {
                let rx = p.rx.take().unwrap();
                self.term = Some(p);
                cx.spawn(async move |this, cx| {
                    while let Ok(ev) = rx.recv().await {
                        match ev {
                            Ev::Wake => {
                                if this.update(cx, |t, cx| { if let Some(p) = &t.term { if p.id == id { p.woke.store(false, Ordering::Release); cx.notify(); } } }).is_err() { break; }
                                cx.background_executor().timer(Duration::from_millis(12)).await;
                            }
                            Ev::Exit => { this.update(cx, |t, cx| { if t.term.as_ref().map(|p| p.id) == Some(id) { t.term_close(cx); } }).ok(); break; }
                        }
                    }
                }).detach();
            }
            Err(e) => { self.term_open = false; self.term_focus = false; if let Some(t) = self.tabs.get_mut(self.active) { t.hint = Some(format!("Terminal failed: {e}")); } }
        }
    }

    pub fn term_close(&mut self, cx: &mut Context<Self>) {
        if let Some(mut p) = self.term.take() { p.kill(false); }
        self.term_open = false; self.term_focus = false; self.term_drag = false;
        cx.notify();
    }

    pub fn term_kill_now(&mut self) { if let Some(p) = self.term.as_mut() { p.kill(true); } }

    pub fn term_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(p) = self.term.as_ref() else { return };
        let k = &ev.keystroke;
        let m = &k.modifiers;
        if m.control && m.shift && !m.alt {
            match k.key.as_str() {
                "c" => { if let Some(s) = p.selection_text() { cx.write_to_clipboard(ClipboardItem::new_string(s)); } return; }
                "v" => { if let Some(s) = cx.read_from_clipboard().and_then(|c| c.text()) { p.paste(&s); cx.notify(); } return; }
                _ => {}
            }
        }
        if m.control && !m.shift && !m.alt && k.key == "c" {
            if let Some(s) = p.selection_text() { cx.write_to_clipboard(ClipboardItem::new_string(s)); p.clear_selection(); cx.notify(); return; }
        }
        if m.shift && !m.control && !m.alt && (k.key == "pageup" || k.key == "pagedown") {
            p.scroll(if k.key == "pageup" { Scroll::PageUp } else { Scroll::PageDown }); cx.notify(); return;
        }
        if let Some(b) = key_bytes(k, p.app_cursor()) {
            p.clear_selection();
            p.scroll(Scroll::Bottom);
            p.send(b);
            cx.notify();
        }
    }

    pub fn term_view(&mut self, p: Palette, cx: &mut Context<Self>) -> Div {
        let (cols, lines) = self.term_dims();
        let cw = self.tcw;
        let focused = self.term_focus;
        let dark = self.mode.is_dark();
        if let Some(t) = self.term.as_mut() { t.resize(cols, lines, cw); }
        let rows = self.term.as_ref().map(|t| t.rows(&p, dark, focused)).unwrap_or_default();
        let name = self.term.as_ref().map(|t| t.shell.clone()).unwrap_or_default();
        let bounds = self.term_bounds.clone();
        let origin = move |ev_pos: gpui_kit::Point<Pixels>| { let b = bounds.get(); (f32::from(ev_pos.x - b.origin.x), f32::from(ev_pos.y - b.origin.y)) };
        let o1 = origin.clone(); let o2 = origin.clone();
        let bounds2 = self.term_bounds.clone();
        div().bg(p.panel).border_t_1().border_color(if focused { p.accent.opacity(0.6) } else { p.border }).overflow_hidden()
            .h(px(self.term_h)).flex_none().flex().flex_col()
            .child(h_flex().h(px(HEAD)).flex_none().px_3().items_center().justify_between().text_xs().text_color(p.fg_dim)
                .child(h_flex().gap_2().child("TERMINAL").child(div().id("term-shell").tooltip(crate::tip("The shell program running in this terminal")).text_color(p.fg_dim.opacity(0.7)).child(name)))
                .child(div().id("term-x").w(px(18.)).h(px(18.)).flex().items_center().justify_center().rounded(px(4.)).cursor_pointer().hover(|d| d.bg(p.hover))
                    .tooltip(crate::tip("Close the terminal panel and end its shell (Ctrl+` hides it too)")).on_click(cx.listener(|this, _, _, cx| { this.term_close(cx); cx.stop_propagation(); })).child("×")))
            .child(div().id("term-body").relative().flex_1().min_h_0().px(px(PADX)).py(px(PADY)).font_family(theme::mono_font()).text_size(px(FONT)).line_height(px(LH)).text_color(p.fg)
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    this.term_focus = true; this.find_active = false;
                    let (x, y) = o1(ev.position);
                    if let Some(t) = &this.term { t.sel_start(x, y, this.tcw, ev.click_count.clamp(1, 3)); }
                    this.term_sel = true;
                    cx.stop_propagation(); cx.notify();
                }))
                .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                    if !this.term_sel || ev.pressed_button != Some(MouseButton::Left) { return; }
                    let (x, y) = o2(ev.position);
                    if let Some(t) = &this.term { t.sel_update(x, y, this.tcw); cx.notify(); }
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| { this.term_sel = false; }))
                .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                    let dy = match ev.delta { ScrollDelta::Pixels(p) => f32::from(p.y) / LH, ScrollDelta::Lines(l) => l.y * 3.0 };
                    if let Some(t) = this.term.as_mut() {
                        t.scroll_acc += dy;
                        let n = t.scroll_acc.trunc();
                        if n != 0.0 { t.scroll_acc -= n; t.scroll(Scroll::Delta(n as i32)); cx.notify(); }
                    }
                }))
                .child(canvas(move |b, _, _| bounds2.set(b), |_, _, _, _| {}).absolute().size_full())
                .children(rows))
    }

    /// Terminal test hooks: term tsend:<text> tpid:<file> tdump:<file> tscroll:<n> tsel tcopy tpaste tclose
    #[cfg(feature = "testhooks")]
    pub fn term_cmd(&mut self, name: &str, arg: &str, cx: &mut Context<Self>) -> Option<Option<u64>> {
        match name {
            "term" => { if !self.term_open { self.term_toggle(cx); } return Some(Some(1500)); }
            "tsend" => { if let Some(t) = &self.term { t.send(arg.replace('\n', "\r").replace("\\x03", "\x03").replace("\\e", "\x1b").into_bytes()); } return Some(Some(1500)); }
            "tpid" => { if let Some(t) = &self.term { let _ = std::fs::write(arg, t.pid.to_string()); } }
            "tdump" => { if let Some(t) = &self.term { let _ = std::fs::write(arg, t.dump()); } }
            "tscroll" => { if let Some(t) = &self.term { t.scroll(Scroll::Delta(arg.parse().unwrap_or(0))); } cx.notify(); }
            "tsel" => { if let Some(t) = &self.term { t.sel_start(0.0, 0.0, self.tcw, 3); t.sel_update(self.tcw * 40.0, LH * 3.0, self.tcw); } cx.notify(); }
            "tcopy" => { if let Some(s) = self.term.as_ref().and_then(|t| t.selection_text()) { cx.write_to_clipboard(ClipboardItem::new_string(s)); } }
            "tpaste" => { if let Some(s) = cx.read_from_clipboard().and_then(|c| c.text()) { if let Some(t) = &self.term { t.paste(&s); } } return Some(Some(1500)); }
            "tclose" => self.term_close(cx),
            "theight" => { self.term_h = arg.parse().unwrap_or(260.0); cx.notify(); }
            _ => return None,
        }
        Some(None)
    }
}
