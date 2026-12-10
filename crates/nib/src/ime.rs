//! Text input from Windows: typed characters, Unikey/EVKey and IMEs.
//!
//! Windows delivers every typed character as WM_CHAR, and GPUI hands WM_CHAR
//! (and IME compositions) only to a registered input handler. Vietnamese
//! keyboards such as Unikey send their letters as VK_PACKET keystrokes, which
//! produce no KeyDown event at all, only WM_CHAR. Without a handler those
//! letters were dropped ("mất chữ"). So Nib registers one handler for its
//! window and takes all text from it; the KeyDown handler leaves plain
//! printable keys alone (they arrive as WM_CHAR right after) to avoid typing
//! each character twice. Text is fed back through `Nib::key` one character at a
//! time, so every field (editor, find, quick open, tree rename, terminal...)
//! handles it exactly as it handled typed keys before.
use std::ops::Range;

use gpui_kit::*;

use crate::Nib;

/// Which modifier sets still produce text through the input handler. macOS: Option alone composes characters (Option+e, Option+2)
/// and AppKit sends them as text, so alt-only counts; Ctrl or Cmd never does. Elsewhere: none, or Ctrl+Alt (AltGr).
fn mods_make_text(m: &Modifiers, mac: bool) -> bool {
    if m.platform { return false; }
    if mac { !m.control } else { m.control == m.alt }
}

impl Nib {
    /// A plain printable keystroke whose text Windows also sends as WM_CHAR.
    /// Ctrl+key and Alt+key send no WM_CHAR (Alt sends WM_SYSCHAR); AltGr (Ctrl+Alt) does.
    pub(crate) fn char_comes_as_text(ev: &KeyDownEvent) -> bool {
        let k = &ev.keystroke;
        let m = &k.modifiers;
        if !mods_make_text(m, cfg!(target_os = "macos")) { return false; }
        k.key_char.as_deref().is_some_and(|c| !c.is_empty() && !c.chars().any(|c| c.is_control()))
    }

    fn feed_key(&mut self, key: &str, ch: Option<String>, cx: &mut Context<Self>) {
        let ev = KeyDownEvent { keystroke: Keystroke { modifiers: Modifiers::default(), key: key.to_string(), key_char: ch }, is_held: false, prefer_character_input: false };
        self.key(&ev, cx);
    }

    /// Type `s` as if each character had been pressed.
    pub(crate) fn type_chars(&mut self, s: &str, cx: &mut Context<Self>) {
        for c in s.chars().filter(|c| !c.is_control()) {
            let key = if c == ' ' { "space".to_string() } else { c.to_lowercase().to_string() };
            self.feed_key(&key, Some(c.to_string()), cx);
        }
    }

    /// Remove the IME preview text typed so far (it is shown in place, like typed text).
    fn drop_marked(&mut self, cx: &mut Context<Self>) {
        for _ in 0..std::mem::take(&mut self.ime_marked) { self.feed_key("backspace", None, cx); }
    }
}

impl EntityInputHandler for Nib {
    fn text_for_range(&mut self, _r: Range<usize>, _adj: &mut Option<Range<usize>>, _w: &mut Window, _cx: &mut Context<Self>) -> Option<String> { None }
    fn selected_text_range(&mut self, _ignore: bool, _w: &mut Window, _cx: &mut Context<Self>) -> Option<UTF16Selection> { None }
    fn marked_text_range(&self, _w: &mut Window, _cx: &mut Context<Self>) -> Option<Range<usize>> {
        (self.ime_marked > 0).then(|| 0..self.ime_marked)
    }
    fn unmark_text(&mut self, _w: &mut Window, _cx: &mut Context<Self>) { self.ime_marked = 0; }
    fn replace_text_in_range(&mut self, _r: Option<Range<usize>>, text: &str, _w: &mut Window, cx: &mut Context<Self>) {
        self.drop_marked(cx);
        self.type_chars(text, cx);
    }
    fn replace_and_mark_text_in_range(&mut self, _r: Option<Range<usize>>, text: &str, _sel: Option<Range<usize>>, _w: &mut Window, cx: &mut Context<Self>) {
        self.drop_marked(cx);
        self.type_chars(text, cx);
        self.ime_marked = text.chars().filter(|c| !c.is_control()).count();
    }
    fn bounds_for_range(&mut self, _r: Range<usize>, _b: Bounds<Pixels>, _w: &mut Window, _cx: &mut Context<Self>) -> Option<Bounds<Pixels>> { None }
    fn character_index_for_point(&mut self, _p: Point<Pixels>, _w: &mut Window, _cx: &mut Context<Self>) -> Option<usize> { None }
}

#[cfg(test)]
mod tests {
    // explicit imports: the glob from gpui_kit also brings gpui's own `test` attribute macro
    use super::mods_make_text;
    use gpui_kit::Modifiers;
    fn m(control: bool, alt: bool, platform: bool) -> Modifiers { Modifiers { control, alt, platform, ..Default::default() } }
    #[test]
    fn modifier_rules() {
        assert!(mods_make_text(&m(false, false, false), false) && mods_make_text(&m(false, false, false), true));
        assert!(mods_make_text(&m(true, true, false), false)); // AltGr
        assert!(!mods_make_text(&m(false, true, false), false)); // Alt+key on Windows/Linux: no text
        assert!(!mods_make_text(&m(true, false, false), false));
        assert!(mods_make_text(&m(false, true, false), true)); // macOS Option composes text
        assert!(!mods_make_text(&m(true, false, false), true) && !mods_make_text(&m(false, false, true), true));
    }
}
