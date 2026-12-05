//! Tab kinds beyond plain text: routing by extension / header sniff, preview modes, per-tab extra state.
use std::path::Path;

use crate::{imgview, preview, sqlview, structview};

/// What a file opens as.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Route { Text, Image, Sqlite }

pub const IMAGE_EXT: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "svg"];
pub const SQLITE_EXT: &[&str] = &["db", "sqlite", "sqlite3", "db3"];

fn ext_of(p: &Path) -> String { p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default() }

/// Image extensions open the image viewer (no text load, no mmap); SQLite extensions the database viewer;
/// any other file is opened as a database only when it starts with the SQLite header (`sniff`).
pub fn route(path: &Path, sniff: impl Fn(&Path) -> bool) -> Route {
    let e = ext_of(path);
    if IMAGE_EXT.contains(&e.as_str()) { return Route::Image; }
    if SQLITE_EXT.contains(&e.as_str()) { return Route::Sqlite; }
    if sniff(path) { Route::Sqlite } else { Route::Text }
}

/// Which text files get the Source / Preview / Split toolbar.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PKind { Md, Html, Mermaid }

pub fn preview_kind(path: &Path) -> Option<PKind> {
    match ext_of(path).as_str() { "md" | "markdown" => Some(PKind::Md), "html" | "htm" => Some(PKind::Html), "mmd" | "mermaid" => Some(PKind::Mermaid), _ => None }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum PMode { #[default] Source, Preview, Split }

/// Non-text tab payload.
#[derive(Default)]
pub enum View { #[default] Text, Image(Box<imgview::ImgState>), Sql(Box<sqlview::SqlState>) }

/// Everything the newer tab kinds add to `Tab` (one field, so existing constructors only add `x: Default::default()`).
#[derive(Default)]
pub struct TabX { pub view: View, pub pmode: PMode, pub pv: preview::PvState, pub sv: structview::SvState, /** read-only second view of a file open (editable) in another pane */ pub mirror: bool }

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use std::path::PathBuf;

    #[test]
    fn routes_by_extension() {
        let no = |_: &Path| false;
        for f in ["a.png", "A.JPG", "x.jpeg", "x.gif", "x.webp", "x.bmp", "x.ico", "logo.SVG"] { assert_eq!(route(&PathBuf::from(f), no), Route::Image, "{f}"); }
        for f in ["a.db", "a.sqlite", "a.SQLITE3", "a.db3"] { assert_eq!(route(&PathBuf::from(f), no), Route::Sqlite, "{f}"); }
        for f in ["a.rs", "README.md", "noext", "a.png.txt", "a.html"] { assert_eq!(route(&PathBuf::from(f), no), Route::Text, "{f}"); }
    }

    #[test]
    fn unknown_binary_is_sniffed() {
        assert_eq!(route(Path::new("data.bin"), |_| true), Route::Sqlite);
        assert_eq!(route(Path::new("data.bin"), |_| false), Route::Text);
        // extension wins over the sniff for images
        assert_eq!(route(Path::new("p.png"), |_| true), Route::Image);
    }

    #[test]
    fn sniff_real_header() {
        let d = std::env::temp_dir().join(format!("nib-route-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (a, b) = (d.join("blob"), d.join("text"));
        let mut h = b"SQLite format 3\0".to_vec(); h.extend([0u8; 100]);
        std::fs::write(&a, h).unwrap();
        std::fs::write(&b, "just text, long enough to hold a header").unwrap();
        assert_eq!(route(&a, nib_sqlite::is_sqlite_file), Route::Sqlite);
        assert_eq!(route(&b, nib_sqlite::is_sqlite_file), Route::Text);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn preview_kinds() {
        assert_eq!(preview_kind(Path::new("a.MD")), Some(PKind::Md));
        assert_eq!(preview_kind(Path::new("a.markdown")), Some(PKind::Md));
        assert_eq!(preview_kind(Path::new("a.htm")), Some(PKind::Html));
        assert_eq!(preview_kind(Path::new("a.mmd")), Some(PKind::Mermaid));
        assert_eq!(preview_kind(Path::new("a.txt")), None);
    }
}
