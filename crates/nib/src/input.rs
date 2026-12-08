//! Single-line text field: state with a real selection (anchor + cursor), keyboard editing, and the
//! shared drawing / mouse helper every field uses (find / replace boxes, folder search, filters,
//! quick open, tree rename, language picker, structured-view filter and search).
use std::{cell::{Cell, RefCell}, rc::Rc};

use gpui_kit::*;

use crate::theme::Palette;

/// State shared with the paint pass and the mouse listeners (they outlive one `&LineInput`).
/// `cur`/`anchor` are char indices; the measurement (`xs`) is refreshed on every paint.
#[derive(Default)]
struct Geo {
    cur: Cell<usize>,
    anchor: Cell<usize>,
    drag: Cell<bool>,
    /// Window x of the text origin and of every char boundary (len = chars + 1), relative to it.
    left: Cell<f32>,
    xs: RefCell<Vec<f32>>,
    /// Text and font size `xs` was measured for, and the text the mouse handlers act on.
    text: RefCell<String>,
    size: Cell<f32>,
}

pub struct LineInput { pub text: String, geo: Rc<Geo>, /// Set by Ctrl+C / Ctrl+X; the caller writes it to the clipboard (see `handle`).
    pub copied: Option<String> }

impl Default for LineInput { fn default() -> Self { LineInput { text: String::new(), geo: Rc::new(Geo::default()), copied: None } } }
impl Clone for LineInput {
    fn clone(&self) -> Self {
        let g = Geo::default();
        g.cur.set(self.cur()); g.anchor.set(self.anchor());
        LineInput { text: self.text.clone(), geo: Rc::new(g), copied: None }
    }
}

fn is_word(c: char) -> bool { c.is_alphanumeric() || c == '_' }
fn class(c: char) -> u8 { if c.is_whitespace() { 0 } else if is_word(c) { 1 } else { 2 } }
fn byte_of(s: &str, ci: usize) -> usize { s.char_indices().nth(ci).map(|x| x.0).unwrap_or(s.len()) }

/// Char index of the previous word start (Ctrl+Left).
pub fn word_left(s: &str, i: usize) -> usize {
    let c: Vec<char> = s.chars().collect();
    let mut j = i.min(c.len());
    while j > 0 && !is_word(c[j - 1]) { j -= 1; }
    while j > 0 && is_word(c[j - 1]) { j -= 1; }
    j
}
/// Char index of the next word end (Ctrl+Right).
pub fn word_right(s: &str, i: usize) -> usize {
    let c: Vec<char> = s.chars().collect();
    let mut j = i.min(c.len());
    while j < c.len() && !is_word(c[j]) { j += 1; }
    while j < c.len() && is_word(c[j]) { j += 1; }
    j
}
/// The run of same-class chars (word / blanks / punctuation) around char boundary `i` (double click).
pub fn word_at(s: &str, i: usize) -> (usize, usize) {
    let c: Vec<char> = s.chars().collect();
    if c.is_empty() { return (0, 0); }
    let k = i.min(c.len() - 1);
    let cl = class(c[k]);
    let (mut a, mut b) = (k, k + 1);
    while a > 0 && class(c[a - 1]) == cl { a -= 1; }
    while b < c.len() && class(c[b]) == cl { b += 1; }
    (a, b)
}
/// Index of the char boundary whose x (relative to the text origin) is nearest to `rel`.
pub fn nearest(xs: &[f32], rel: f32) -> usize {
    let mut best = 0;
    for (i, x) in xs.iter().enumerate() {
        if (x - rel).abs() < (xs[best] - rel).abs() { best = i; }
    }
    best
}

impl Geo {
    fn index_at(&self, x: f32) -> usize {
        let xs = self.xs.borrow();
        let i = nearest(&xs, x - self.left.get());
        i.min(self.text.borrow().chars().count())
    }
    /// Mouse press at char boundary `idx`: click places the caret (Shift extends), double selects a word, triple all.
    fn press(&self, text: &str, idx: usize, shift: bool, clicks: usize) {
        let n = text.chars().count();
        let idx = idx.min(n);
        match clicks {
            0 | 1 => { self.cur.set(idx); if !shift { self.anchor.set(idx); } self.drag.set(true); }
            2 => { let (a, b) = word_at(text, idx); self.anchor.set(a); self.cur.set(b); self.drag.set(false); }
            _ => { self.anchor.set(0); self.cur.set(n); self.drag.set(false); }
        }
    }
}

impl LineInput {
    pub fn cur(&self) -> usize { self.geo.cur.get() }
    pub fn anchor(&self) -> usize { self.geo.anchor.get() }
    pub fn count(&self) -> usize { self.text.chars().count() }
    /// Replace the text and select all of it (typing then replaces it).
    pub fn set(&mut self, s: &str) { self.text = s.to_string(); self.geo.anchor.set(0); self.geo.cur.set(self.count()); }
    pub fn select_all(&mut self) { self.geo.anchor.set(0); self.geo.cur.set(self.count()); }
    /// Collapse the selection onto the caret.
    pub fn deselect(&mut self) { self.geo.anchor.set(self.cur()); }
    pub fn has_sel(&self) -> bool { self.cur() != self.anchor() }
    /// Selected char range, ordered.
    pub fn range(&self) -> (usize, usize) { let (a, c) = (self.anchor().min(self.count()), self.cur().min(self.count())); (a.min(c), a.max(c)) }
    pub fn selected(&self) -> &str { let (a, b) = self.range(); &self.text[self.byte(a)..self.byte(b)] }
    fn byte(&self, ci: usize) -> usize { byte_of(&self.text, ci) }
    fn put(&self, cur: usize, anchor: usize) { self.geo.cur.set(cur); self.geo.anchor.set(anchor); }
    /// Delete the selection; returns whether there was one.
    pub fn delete_sel(&mut self) -> bool {
        if !self.has_sel() { return false; }
        let (a, b) = self.range();
        let (x, y) = (self.byte(a), self.byte(b));
        self.text.replace_range(x..y, "");
        self.put(a, a);
        true
    }
    /// Insert at the caret, replacing the selection.
    pub fn insert(&mut self, s: &str) {
        self.delete_sel();
        let c = self.cur().min(self.count());
        let b = self.byte(c);
        self.text.insert_str(b, s);
        let n = c + s.chars().count();
        self.put(n, n);
    }
    fn move_to(&mut self, to: usize, shift: bool) {
        self.geo.cur.set(to);
        if !shift { self.geo.anchor.set(to); }
    }
    /// Handle one key. Returns Some(text_changed) when consumed.
    pub fn key(&mut self, key: &str, ch: Option<&str>, ctrl: bool, shift: bool, clip: Option<String>) -> Option<bool> {
        let n = self.count();
        let cur = self.cur().min(n);
        match key {
            "a" if ctrl => { self.select_all(); Some(false) }
            "c" | "x" if ctrl => {
                if !self.has_sel() { return None; }
                self.copied = Some(self.selected().to_string());
                Some(key == "x" && self.delete_sel())
            }
            "v" if ctrl => { let t = clip?; let t: String = t.lines().next().unwrap_or("").to_string(); self.insert(&t); Some(true) }
            "left" => {
                let to = if ctrl { word_left(&self.text, cur) } else if self.has_sel() && !shift { self.range().0 } else { cur.saturating_sub(1) };
                self.move_to(to, shift); Some(false)
            }
            "right" => {
                let to = if ctrl { word_right(&self.text, cur) } else if self.has_sel() && !shift { self.range().1 } else { (cur + 1).min(n) };
                self.move_to(to, shift); Some(false)
            }
            "home" => { self.move_to(0, shift); Some(false) }
            "end" => { self.move_to(n, shift); Some(false) }
            "backspace" | "delete" => {
                if self.delete_sel() { return Some(true); }
                let (a, b) = if key == "backspace" {
                    if cur == 0 { return Some(false); }
                    (if ctrl { word_left(&self.text, cur) } else { cur - 1 }, cur)
                } else {
                    if cur >= n { return Some(false); }
                    (cur, if ctrl { word_right(&self.text, cur) } else { cur + 1 })
                };
                let (x, y) = (self.byte(a), self.byte(b));
                self.text.replace_range(x..y, "");
                self.put(a, a);
                Some(true)
            }
            _ => {
                if ctrl { return None; }
                let c = ch?;
                if c.chars().any(|c| c.is_control()) { return None; }
                self.insert(c); Some(true)
            }
        }
    }
    /// Test hook: what a mouse press at window x does (same path as the real listener).
    pub fn click_at(&self, x: f32, shift: bool, clicks: usize) { let t = self.geo.text.borrow().clone(); self.geo.press(&t, self.geo.index_at(x), shift, clicks); self.geo.drag.set(false); }
    /// Test hook: measured text origin and char boundary offsets from the last paint.
    pub fn measured(&self) -> (f32, Vec<f32>) { (self.geo.left.get(), self.geo.xs.borrow().clone()) }
    /// `key` for a real keystroke: reads the clipboard for Ctrl+V and writes it for Ctrl+C / Ctrl+X.
    pub fn handle(&mut self, k: &Keystroke, cx: &mut App) -> Option<bool> {
        let ctrl = k.modifiers.control && !k.modifiers.alt;
        let clip = if ctrl && k.key == "v" { cx.read_from_clipboard().and_then(|c| c.text()) } else { None };
        let r = self.key(&k.key, k.key_char.as_deref(), ctrl, k.modifiers.shift, clip);
        if let Some(t) = self.copied.take() { cx.write_to_clipboard(ClipboardItem::new_string(t)); }
        r
    }
}

/// The text of a field with selection and caret, plus the measuring canvas and mouse handling.
/// `placeholder` is shown (dim) after the caret while the text is empty. Give the parent
/// `cursor_text()`; the row fills the free width of its flex parent so clicks right of the text land.
pub fn text_row(inp: &LineInput, active: bool, p: Palette, caret_h: f32, placeholder: Option<&str>) -> Div {
    let geo = inp.geo.clone();
    let text = inp.text.clone();
    let (lo, hi) = inp.range();
    let cur = inp.cur().min(inp.count());
    let (a, b) = (inp.byte(lo), inp.byte(hi));
    let bar = || div().w(px(1.)).h(px(caret_h)).flex_none().bg(p.fg);
    let mut row = div().relative().flex().flex_1().min_w_0().h_full().items_center().whitespace_nowrap();
    let g2 = geo.clone();
    let t2 = text.clone();
    row = row.child(canvas(
        move |bounds, window, _cx| {
            // Measure with the text style this row inherits (font and size of the parent).
            let ts = window.text_style();
            let fs = f32::from(ts.font_size.to_pixels(window.rem_size()));
            g2.left.set(f32::from(bounds.origin.x));
            if *g2.text.borrow() != t2 || g2.size.get() != fs || g2.xs.borrow().is_empty() {
                let n = t2.chars().count();
                let xs: Vec<f32> = if t2.is_empty() { vec![0.] } else {
                    let line = window.text_system().shape_line(t2.clone().into(), px(fs), &[ts.to_run(t2.len())], None);
                    (0..=n).map(|i| f32::from(line.x_for_index(byte_of(&t2, i)))).collect()
                };
                *g2.xs.borrow_mut() = xs;
                *g2.text.borrow_mut() = t2;
                g2.size.set(fs);
            }
            window.insert_hitbox(bounds, HitboxBehavior::Normal)
        },
        move |_bounds, hb, window, _cx| {
            let g = geo.clone();
            // Capture phase: the owner's own mouse-down handler (focus, stop_propagation) cannot starve us.
            window.on_mouse_event(move |e: &MouseDownEvent, phase, window, _cx| {
                if phase != DispatchPhase::Capture || e.button != MouseButton::Left || !hb.is_hovered(window) { return; }
                let text = g.text.borrow().clone();
                g.press(&text, g.index_at(f32::from(e.position.x)), e.modifiers.shift, e.click_count);
                window.refresh();
            });
            let g = geo.clone();
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, _cx| {
                if phase != DispatchPhase::Capture || !g.drag.get() { return; }
                if e.pressed_button != Some(MouseButton::Left) { g.drag.set(false); return; }
                g.cur.set(g.index_at(f32::from(e.position.x)));
                window.refresh();
            });
            let g = geo.clone();
            window.on_mouse_event(move |_: &MouseUpEvent, phase, _window, _cx| { if phase == DispatchPhase::Capture { g.drag.set(false); } });
        },
    ).absolute().size_full());
    let (pre, mid, post) = (&text[..a], &text[a..b], &text[b..]);
    if !pre.is_empty() { row = row.child(pre.to_string()); }
    if active && lo == hi { row = row.child(bar()); }
    if !mid.is_empty() {
        if active && cur == lo { row = row.child(bar()); }
        row = row.child(div().bg(p.selection).child(mid.to_string()));
        if active && cur == hi { row = row.child(bar()); }
    }
    if !post.is_empty() { row = row.child(post.to_string()); }
    if text.is_empty() { if let Some(ph) = placeholder { row = row.child(div().text_color(p.fg_dim).child(ph.to_string())); } }
    row
}

#[cfg(test)]
mod tests {
    use super::{nearest, word_at, word_left, word_right, Geo, LineInput};

    fn li(s: &str, cur: usize, anchor: usize) -> LineInput { let l = LineInput { text: s.into(), ..Default::default() }; l.put(cur, anchor); l }
    fn k(l: &mut LineInput, key: &str, ctrl: bool, shift: bool) -> Option<bool> { l.key(key, None, ctrl, shift, None) }

    #[test]
    fn shift_arrows_extend_and_plain_arrows_collapse() {
        let mut l = li("hello", 2, 2);
        k(&mut l, "right", false, true); k(&mut l, "right", false, true);
        assert_eq!((l.range(), l.selected()), ((2, 4), "ll"));
        k(&mut l, "left", false, true);
        assert_eq!(l.selected(), "l");
        k(&mut l, "right", false, false); // collapse to the right edge
        assert_eq!((l.cur(), l.has_sel()), (3, false));
        k(&mut l, "left", false, true); k(&mut l, "left", false, true);
        k(&mut l, "left", false, false); // collapse to the left edge
        assert_eq!((l.cur(), l.has_sel()), (1, false));
        k(&mut l, "end", false, true);
        assert_eq!(l.selected(), "ello");
        k(&mut l, "home", false, true);
        assert_eq!(l.selected(), "h");
    }

    #[test]
    fn word_jumps() {
        assert_eq!(word_right("foo bar_baz  qux", 0), 3);
        assert_eq!(word_right("foo bar_baz  qux", 3), 11);
        assert_eq!(word_left("foo bar_baz  qux", 16), 13);
        assert_eq!(word_left("foo bar_baz  qux", 13), 4);
        assert_eq!(word_left("foo", 0), 0);
        assert_eq!(word_right("foo", 3), 3);
        let mut l = li("foo bar", 7, 7);
        k(&mut l, "left", true, true);
        assert_eq!(l.selected(), "bar");
        k(&mut l, "backspace", true, false);
        assert_eq!(l.text, "foo "); // the selection goes first, not a second word
    }

    #[test]
    fn typing_paste_backspace_replace_selection() {
        let mut l = li("hello world", 5, 0);
        l.insert("X");
        assert_eq!((l.text.as_str(), l.cur(), l.has_sel()), ("X world", 1, false));
        let mut l = li("abcdef", 4, 1);
        assert_eq!(k(&mut l, "backspace", false, false), Some(true));
        assert_eq!((l.text.as_str(), l.cur()), ("aef", 1));
        let mut l = li("abcdef", 2, 5);
        assert_eq!(k(&mut l, "delete", false, false), Some(true));
        assert_eq!(l.text, "abf");
        let mut l = li("abcdef", 6, 0);
        assert_eq!(l.key("v", None, true, false, Some("zz\nyy".into())), Some(true));
        assert_eq!(l.text, "zz");
        let mut l = li("abc def", 3, 3);
        k(&mut l, "backspace", true, false);
        assert_eq!(l.text, " def");
        k(&mut l, "delete", true, false);
        assert_eq!(l.text, "");
        assert_eq!(l.key("é", Some("é"), false, false, None), Some(true));
        assert_eq!((l.text.as_str(), l.cur()), ("é", 1));
    }

    #[test]
    fn select_all_copy_cut() {
        let mut l = li("héllo", 1, 1);
        assert_eq!(k(&mut l, "c", true, false), None); // nothing selected: not consumed
        k(&mut l, "a", true, false);
        assert_eq!(l.selected(), "héllo");
        assert_eq!(k(&mut l, "c", true, false), Some(false));
        assert_eq!(l.copied.take().as_deref(), Some("héllo"));
        let mut l = li("héllo", 3, 1);
        assert_eq!(k(&mut l, "x", true, false), Some(true));
        assert_eq!((l.copied.take().as_deref(), l.text.as_str(), l.cur()), (Some("él"), "hlo", 1));
    }

    #[test]
    fn set_selects_all_and_deselect_keeps_caret_at_end() {
        let mut l = LineInput::default();
        l.set("abc");
        assert!(l.has_sel());
        l.deselect();
        assert_eq!((l.cur(), l.has_sel()), (3, false));
        let mut l = LineInput::default();
        l.set("abc");
        l.insert("z");
        assert_eq!(l.text, "z");
    }

    #[test]
    fn nearest_boundary_and_word_at() {
        let xs = [0., 10., 20., 30.];
        assert_eq!([nearest(&xs, -5.), nearest(&xs, 4.), nearest(&xs, 6.), nearest(&xs, 24.), nearest(&xs, 99.)], [0, 0, 1, 2, 3]);
        assert_eq!(word_at("foo  bar", 1), (0, 3));
        assert_eq!(word_at("foo  bar", 4), (3, 5));
        assert_eq!(word_at("foo  bar", 8), (5, 8));
        assert_eq!(word_at("", 0), (0, 0));
    }

    #[test]
    fn mouse_press_drag_shift_double_triple() {
        let g = Geo::default();
        let t = "foo bar";
        g.press(t, 2, false, 1);
        assert_eq!((g.cur.get(), g.anchor.get(), g.drag.get()), (2, 2, true));
        g.cur.set(6); // drag
        assert_eq!((g.anchor.get(), g.cur.get()), (2, 6));
        g.press(t, 7, true, 1); // shift+click extends from the anchor
        assert_eq!((g.anchor.get(), g.cur.get()), (2, 7));
        g.press(t, 5, false, 2);
        assert_eq!((g.anchor.get(), g.cur.get(), g.drag.get()), (4, 7, false));
        g.press(t, 1, false, 3);
        assert_eq!((g.anchor.get(), g.cur.get()), (0, 7));
        g.press(t, 99, false, 1);
        assert_eq!(g.cur.get(), 7);
    }
}
