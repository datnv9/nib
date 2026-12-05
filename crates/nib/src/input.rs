//! Minimal single-line text field state (find / replace boxes, go-to line).
#[derive(Default, Clone)]
pub struct LineInput { pub text: String, pub cur: usize, pub all: bool }

impl LineInput {
    pub fn set(&mut self, s: &str) { self.text = s.to_string(); self.cur = s.chars().count(); self.all = true; }
    fn byte(&self, ci: usize) -> usize { self.text.char_indices().nth(ci).map(|x| x.0).unwrap_or(self.text.len()) }
    pub fn insert(&mut self, s: &str) {
        if self.all { self.text.clear(); self.cur = 0; self.all = false; }
        let b = self.byte(self.cur);
        self.text.insert_str(b, s);
        self.cur += s.chars().count();
    }
    /// Handle one key. Returns Some(text_changed) when consumed.
    pub fn key(&mut self, key: &str, ch: Option<&str>, ctrl: bool, clip: Option<String>) -> Option<bool> {
        let n = self.text.chars().count();
        match key {
            "a" if ctrl => { self.all = true; self.cur = n; Some(false) }
            "v" if ctrl => { let t = clip?; let t: String = t.lines().next().unwrap_or("").to_string(); self.insert(&t); Some(true) }
            "left" => { self.all = false; self.cur = self.cur.saturating_sub(1); Some(false) }
            "right" => { self.all = false; self.cur = (self.cur + 1).min(n); Some(false) }
            "home" => { self.all = false; self.cur = 0; Some(false) }
            "end" => { self.all = false; self.cur = n; Some(false) }
            "backspace" => {
                if self.all { self.text.clear(); self.cur = 0; self.all = false; return Some(true); }
                if self.cur == 0 { return Some(false); }
                let (a, b) = (self.byte(self.cur - 1), self.byte(self.cur));
                self.text.replace_range(a..b, ""); self.cur -= 1; Some(true)
            }
            "delete" => {
                if self.all { self.text.clear(); self.cur = 0; self.all = false; return Some(true); }
                if self.cur >= n { return Some(false); }
                let (a, b) = (self.byte(self.cur), self.byte(self.cur + 1));
                self.text.replace_range(a..b, ""); Some(true)
            }
            _ => {
                if ctrl { return None; }
                let c = ch?;
                if c.chars().any(|c| c.is_control()) { return None; }
                self.insert(c); Some(true)
            }
        }
    }
}
