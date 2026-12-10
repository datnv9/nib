//! Non-Windows stand-in for `webview.rs` (same public API, no embedded browser). HTML preview falls back to the
//! built-in simplified renderer (the tab's "Open in browser" button still works), Mermaid shows its "missing" note.
//! The embedded WebView2 engine and its helpers (and their tests) exist on Windows only.
use std::{path::{Path, PathBuf}, rc::Rc, sync::{Arc, OnceLock}};

pub const BROAD_MSG: &str = "Folder too broad: move the page into its own folder to run its scripts or load its images and styles.";

// Never constructed here; the variants exist so the shared match arms in main.rs compile.
#[allow(dead_code)]
#[derive(Debug)]
pub enum Ev { Link(String), Mmd(String) }

#[allow(dead_code)]
#[derive(Debug)]
pub enum Built { Html(u64, Result<(), String>), Engine(Result<(), String>) }

/// Never created here (`html_view` is always None).
pub struct Handle;
impl Handle {
    pub fn place(&self, _x: i32, _y: i32, _w: u32, _h: u32) {}
}

#[derive(Default)]
pub struct Wv;

pub fn available() -> &'static Result<String, String> {
    static A: OnceLock<Result<String, String>> = OnceLock::new();
    A.get_or_init(|| Err("no embedded browser on this system".to_string()))
}

pub fn missing_note(err: &str) -> String { format!("The embedded browser is not available ({err})") }

/// Nothing is created in the temp folder here, so there is nothing to sweep.
pub fn sweep_stale(_tmp: &Path) -> usize { 0 }

/// Minimal base64 decoder (standard alphabet, padding optional, whitespace ignored). None on invalid input.
pub fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b' ' | b'\r' | b'\n' | b'\t' => continue,
            _ => return None,
        } as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 { bits -= 8; out.push((acc >> bits) as u8); acc &= (1 << bits) - 1; }
    }
    Some(out)
}

impl Wv {
    pub fn take_rx(&self) -> Option<async_channel::Receiver<Ev>> { None }
    pub fn unavailable(&self) -> Option<String> { available().as_ref().err().map(|e| missing_note(e)) }
    pub fn has_html(&self, _tab: u64) -> bool { false }
    #[cfg(feature = "testhooks")]
    pub fn count_html(&self) -> usize { 0 }
    pub fn html_view(&self, _tab: u64) -> Option<Rc<Handle>> { None }
    pub fn dir(&self) -> PathBuf { std::env::temp_dir() }
    pub fn capture<T: ?Sized>(&self, _win: &T) {}
    pub fn is_pending(&self, _tab: u64) -> bool { false }
    pub fn queue_html(&self, _tab: u64, _root: PathBuf, _doc: Arc<str>, _scripts: bool, _protect: &[u64]) {}
    pub fn queue_engine(&self) {}
    pub fn claim_runner(&self) -> bool { false }
    pub fn release_runner(&self) {}
    pub fn build_one(&self) -> Option<Built> { None }
    pub fn set_doc(&self, _tab: u64, _text: Arc<str>) {}
    pub fn set_scripts(&self, _tab: u64, _on: bool) -> Result<(), String> { Err(missing_note("no embedded browser")) }
    pub fn is_broad(&self, _tab: u64) -> bool { false }
    pub fn scripts_on(&self, _tab: u64) -> bool { false }
    pub fn drop_html(&self, _tab: u64) {}
    pub fn mark_shown(&self, _tab: u64) {}
    pub fn finish_frame(&self, _live: &[u64], _overlay: bool, _dark: bool) {}
    pub fn focus_parent(&self) {}
    pub fn engine_exists(&self) -> bool { false }
    pub fn engine_ready(&self) -> bool { false }
    pub fn set_engine_ready(&self) {}
    pub fn drop_engine(&self) {}
    pub fn engine_post(&self, _json: &str) -> Result<(), String> { Err(missing_note("no embedded browser")) }
    pub fn shutdown(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stub_reports_unavailable() {
        assert!(available().is_err());
        assert!(Wv::default().unavailable().is_some());
        assert_eq!(b64_decode("aGk=").unwrap(), b"hi");
    }
}
