//! Lazy folder tree rows (one directory level read per expand, never a recursive scan).
use std::{fs, path::{Path, PathBuf}, time::SystemTime};

#[derive(Clone)]
pub struct Row {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub depth: usize,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
    pub expanded: bool,
    /// Placeholder row holding the inline name input of New File / New Folder (never read from disk).
    pub ph: bool,
}

/// Children of `dir`, folders first, then case-insensitive by name.
pub fn read_dir(dir: &Path, depth: usize) -> Vec<Row> {
    let Ok(rd) = fs::read_dir(dir) else { return vec![] };
    let mut rows: Vec<Row> = rd.flatten().filter_map(|e| {
        let md = e.metadata().ok()?;
        Some(Row {
            path: e.path(), name: e.file_name().to_string_lossy().into_owned(), is_dir: md.is_dir(), depth,
            size: md.len(), modified: md.modified().ok(), created: md.created().ok(), expanded: false, ph: false,
        })
    }).collect();
    rows.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    rows
}

pub fn fmt_size(b: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64; let mut i = 0;
    while v >= 1024.0 && i < 4 { v /= 1024.0; i += 1; }
    if i == 0 { format!("{b} B") } else if v >= 100.0 { format!("{v:.0} {}", U[i]) } else { format!("{v:.1} {}", U[i]) }
}

pub fn fmt_time(t: Option<SystemTime>) -> String {
    match t { Some(t) => chrono::DateTime::<chrono::Local>::from(t).format("%d/%m/%y %H:%M").to_string(), None => String::new() }
}

// ---------------- safe file operations (tree context menu) ----------------

/// Why `name` cannot be used as one file or folder name on Windows (None = fine). Pure, no disk access.
pub fn name_error(name: &str) -> Option<String> {
    if name.is_empty() { return Some("Enter a name".into()); }
    if name != name.trim() { return Some("The name cannot start or end with a space".into()); }
    if name.ends_with('.') { return Some("The name cannot end with a dot".into()); }
    if name == "." || name == ".." { return Some("That name is not allowed".into()); }
    if name.encode_utf16().count() > 255 { return Some("The name is too long (255 characters max)".into()); }
    if let Some(c) = name.chars().find(|c| matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control()) {
        return Some(if c == '/' || c == '\\' { "A name cannot contain / or \\".into() } else { format!("The name cannot contain {}", if c.is_control() { "control characters".to_string() } else { format!("'{c}'") }) });
    }
    let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && matches!(stem.as_bytes()[3], b'1'..=b'9'));
    if reserved { return Some(format!("'{stem}' is a reserved Windows name")); }
    None
}

/// `p` relative to `root` with '/' separators ("" for the root itself); None when `p` is outside `root`.
pub fn rel_path(root: &Path, p: &Path) -> Option<String> {
    let r = p.strip_prefix(root).ok()?;
    Some(r.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"))
}

/// Lexical containment (case-insensitive like NTFS, exact elsewhere; on a case-insensitive macOS volume a differently cased
/// path is refused, which is the safe side): `p` is `root` or lives below it, no `..` tricks.
pub fn in_root(root: &Path, p: &Path) -> bool {
    use std::path::Component::*;
    if p.components().any(|c| matches!(c, ParentDir | CurDir)) { return false; }
    let fold = cfg!(windows);
    let norm = |x: &Path| x.components().map(|c| { let n = c.as_os_str().to_string_lossy(); if fold { n.to_lowercase() } else { n.into_owned() } }).collect::<Vec<_>>();
    let (r, q) = (norm(root), norm(p));
    q.len() >= r.len() && q[..r.len()] == r[..]
}

fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy().into_owned();
    if let Some(r) = s.strip_prefix(r"\\?\UNC\") { return PathBuf::from(format!(r"\\{r}")); }
    match s.strip_prefix(r"\\?\") { Some(r) if r.as_bytes().get(1) == Some(&b':') => PathBuf::from(r), _ => p }
}

/// Validate a path an operation is about to touch: its parent directory (symlinks resolved) must be inside the canonical
/// root. The final component is deliberately NOT resolved, so a link is handled as a link and never followed.
/// `allow_root` lets the root folder itself through (reveal / new file in it).
pub fn safe_target(root: &Path, p: &Path, allow_root: bool) -> Result<PathBuf, String> {
    let croot = strip_verbatim(root.canonicalize().map_err(|e| format!("Cannot read the opened folder: {e}"))?);
    if allow_root {
        if let Ok(c) = p.canonicalize() { if strip_verbatim(c) == croot { return Ok(croot); } }
    }
    let name = p.file_name().ok_or("Not a file or folder path")?;
    if name_error(&name.to_string_lossy()).is_some() { return Err("Unsafe file name".into()); }
    let parent = p.parent().ok_or("Not a file or folder path")?;
    let cparent = strip_verbatim(parent.canonicalize().map_err(|e| format!("Cannot read the parent folder: {e}"))?);
    if !in_root(&croot, &cparent) { return Err("Refused: the path is outside the opened folder".into()); }
    Ok(cparent.join(name))
}

#[cfg(not(windows))]
pub fn is_link(p: &Path) -> bool { std::fs::symlink_metadata(p).map(|m| m.file_type().is_symlink()).unwrap_or(false) }

#[cfg(windows)]
pub fn is_link(p: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    std::fs::symlink_metadata(p).map(|m| m.file_type().is_symlink() || m.file_attributes() & 0x400 != 0).unwrap_or(false)
}

/// Where deleted items go, as the OS calls it.
pub const TRASH: &str = if cfg!(windows) { "Recycle Bin" } else { "Trash" };
/// The OS file manager.
pub const FILE_MANAGER: &str = if cfg!(windows) { "Explorer" } else if cfg!(target_os = "macos") { "Finder" } else { "file manager" };
/// File manager name as used in menu labels.
pub const FM_LABEL: &str = if cfg!(windows) { "File Explorer" } else if cfg!(target_os = "macos") { "Finder" } else { "File Manager" };
/// Tooltip of the Reveal menu item.
pub const REVEAL_TIP: &str = if cfg!(windows) { "Show it in Windows File Explorer" } else if cfg!(target_os = "macos") { "Show it in Finder" } else { "Show it in the file manager" };
/// Tooltip of the Delete menu item.
pub const DELETE_TIP: &str = if cfg!(windows) { "Delete it; asks first and moves it to the Recycle Bin" } else { "Delete it; asks first and moves it to the Trash" };
/// Confirm button and tooltip of the trash dialog.
pub const TRASH_BTN: &str = if cfg!(windows) { "Move to Recycle Bin" } else { "Move to Trash" };
pub const TRASH_BTN_TIP: &str = if cfg!(windows) { "Move it to the Recycle Bin; you can restore it from there" } else { "Move it to the Trash; you can restore it from there" };
/// Tooltip of the "Theme: System" choice.
pub const THEME_SYSTEM_TIP: &str = if cfg!(windows) { "Follow the Windows light or dark setting" } else if cfg!(target_os = "macos") { "Follow the macOS light or dark appearance" } else { "Follow the system light or dark setting" };
/// The OS settings app.
pub const SETTINGS: &str = if cfg!(windows) { "Windows Settings" } else if cfg!(target_os = "macos") { "System Settings" } else { "system settings" };

#[cfg(windows)]
/// Raw command line tail for `explorer.exe`: files are selected inside their folder, folders are opened.
pub fn explorer_args(p: &Path, is_dir: bool) -> String {
    if is_dir { format!("\"{}\"", p.display()) } else { format!("/select,\"{}\"", p.display()) }
}

/// Show the item in the file manager: Linux opens the folder (xdg-open cannot select a file), macOS selects it in Finder.
#[cfg(not(windows))]
pub fn reveal(p: &Path, is_dir: bool) -> std::io::Result<()> {
    let tool = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let exe = crate::sys::find_exe(tool).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, format!("`{tool}` was not found")))?;
    let mut c = std::process::Command::new(exe);
    if cfg!(target_os = "macos") && !is_dir { c.arg("-R"); }
    let target = if cfg!(target_os = "macos") || is_dir { p } else { p.parent().unwrap_or(p) };
    c.arg(target).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().map(|_| ())
}

#[cfg(windows)]
pub fn reveal(p: &Path, is_dir: bool) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    let sr = std::env::var_os("SystemRoot").or_else(|| std::env::var_os("windir")).unwrap_or_else(|| r"C:\Windows".into());
    std::process::Command::new(PathBuf::from(sr).join("explorer.exe")).raw_arg(explorer_args(p, is_dir)).spawn().map(|_| ())
}

#[cfg(windows)]
#[repr(C)]
struct ShFileOp { hwnd: isize, func: u32, from: *const u16, to: *const u16, flags: u16, aborted: i32, mappings: *mut core::ffi::c_void, title: *const u16 }
#[cfg(windows)]
#[link(name = "shell32")]
extern "system" { fn SHFileOperationW(op: *mut ShFileOp) -> i32; }

/// Move to the trash: Linux `gio trash`, then `trash-put`; macOS Finder (osascript). A link is removed as a link. When no tool
/// can do it the item is refused and left alone (never deleted for good).
#[cfg(not(windows))]
pub fn trash(p: &Path) -> Result<(), String> {
    if is_link(p) { return std::fs::remove_file(p).map_err(|e| e.to_string()); }
    let path = p.to_string_lossy().into_owned();
    let tools: Vec<(&str, Vec<&str>)> = if cfg!(target_os = "macos") {
        vec![("osascript", vec!["-e", "on run argv", "-e", "tell application \"Finder\" to delete (POSIX file (item 1 of argv) as alias)", "-e", "end run", &path])]
    } else {
        vec![("gio", vec!["trash", "--", &path]), ("trash-put", vec!["--", &path])]
    };
    let mut tried = false;
    for (name, args) in tools {
        let Some(exe) = crate::sys::find_exe(name) else { continue };
        tried = true;
        let ok = std::process::Command::new(exe).args(&args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null())
            .status().map(|s| s.success()).unwrap_or(false);
        if ok && std::fs::symlink_metadata(p).is_err() { return Ok(()); }
    }
    Err(if tried { "Could not move it to the trash; it was left in place".into() }
        else if cfg!(target_os = "macos") { "Could not move it to the trash (osascript was not found); it was left in place".into() }
        else { "No trash tool found (install `gio` from glib or `trash-cli`); it was left in place".into() })
}

/// Move to the Recycle Bin. A link is removed as a link (the target is never touched); anything the bin cannot hold is refused
/// (FOF_WANTNUKEWARNING) instead of being deleted for good.
#[cfg(windows)]
pub fn trash(p: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    if is_link(p) {
        let md = std::fs::symlink_metadata(p).map_err(|e| e.to_string())?;
        // remove_dir on a directory link / junction removes only the link
        return if md.is_dir() || std::os::windows::fs::MetadataExt::file_attributes(&md) & 0x10 != 0 { std::fs::remove_dir(p) } else { std::fs::remove_file(p) }.map_err(|e| e.to_string());
    }
    let mut from: Vec<u16> = p.as_os_str().encode_wide().collect();
    if from.contains(&0) { return Err("Invalid path".into()); }
    from.extend([0, 0]);
    // FO_DELETE, FOF_SILENT | FOF_NOCONFIRMATION | FOF_ALLOWUNDO | FOF_NOERRORUI | FOF_WANTNUKEWARNING
    let mut op = ShFileOp { hwnd: 0, func: 3, from: from.as_ptr(), to: std::ptr::null(), flags: 0x4 | 0x10 | 0x40 | 0x400 | 0x4000, aborted: 0, mappings: std::ptr::null_mut(), title: std::ptr::null() };
    let rc = unsafe { SHFileOperationW(&mut op) };
    if rc != 0 || op.aborted != 0 { return Err(format!("Could not move it to the Recycle Bin (code {rc:#x})")); }
    if std::fs::symlink_metadata(p).is_ok() { return Err("The item is still there; it was not moved to the Recycle Bin".into()); }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names() {
        for ok in ["a.txt", "Cargo.toml", ".gitignore", "tệp tin.rs", "a b", "CON1", "comx", "con.txt.bak2", "x.y.z"] {
            let bad = ["con.txt.bak2"].contains(&ok);
            assert_eq!(name_error(ok).is_none(), !bad, "{ok}");
        }
        for bad in ["", " a", "a ", "a.", ".", "..", "a/b", "a\\b", "a:b", "a*", "a?", "a\"", "a<b", "a>b", "a|b", "a\nb", "CON", "con", "Nul", "aux.txt", "COM1", "lpt9.log", "PRN.", &"x".repeat(256)] {
            assert!(name_error(bad).is_some(), "{bad:?}");
        }
        assert!(name_error(&"x".repeat(255)).is_none());
    }
    #[cfg(windows)]
    #[test]
    fn relative_and_root() {
        let r = Path::new(r"C:\proj");
        assert_eq!(rel_path(r, Path::new(r"C:\proj\src\a b.rs")).as_deref(), Some("src/a b.rs"));
        assert_eq!(rel_path(r, r).as_deref(), Some(""));
        assert_eq!(rel_path(r, Path::new(r"C:\other\a")), None);
        assert!(in_root(r, Path::new(r"C:\PROJ\src")));
        assert!(in_root(r, r));
        assert!(!in_root(r, Path::new(r"C:\proj2\a")));
        assert!(!in_root(r, Path::new(r"C:\proj\..\x")));
        assert!(!in_root(r, Path::new(r"C:\")));
    }
    #[cfg(not(windows))]
    #[test]
    fn relative_and_root_unix() {
        let r = Path::new("/proj");
        assert_eq!(rel_path(r, Path::new("/proj/src/a b.rs")).as_deref(), Some("src/a b.rs"));
        assert_eq!(rel_path(r, r).as_deref(), Some(""));
        assert_eq!(rel_path(r, Path::new("/other/a")), None);
        assert!(in_root(r, Path::new("/proj/src")));
        assert!(in_root(r, r));
        assert!(!in_root(r, Path::new("/proj2/a")));
        assert!(!in_root(r, Path::new("/proj/../x")));
        assert!(!in_root(r, Path::new("/")));
    }
    #[cfg(windows)]
    #[test]
    fn explorer_command_line() {
        assert_eq!(explorer_args(Path::new(r"C:\a b\tệp.txt"), false), "/select,\"C:\\a b\\tệp.txt\"");
        assert_eq!(explorer_args(Path::new(r"C:\a b"), true), "\"C:\\a b\"");
    }
    #[test]
    fn safe_target_stays_in_root() {
        let d = std::env::temp_dir().join(format!("nib-safe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join("sub").join("f.txt"), "x").unwrap();
        assert!(safe_target(&d, &d.join("sub").join("f.txt"), false).is_ok());
        assert!(safe_target(&d, &d.join("sub").join("..").join("sub").join("f.txt"), false).is_ok());
        assert!(safe_target(&d, &d.join("..").join("evil.txt"), false).is_err());
        assert!(safe_target(&d, &d, false).is_err());
        assert!(safe_target(&d, &d, true).is_ok());
        assert!(safe_target(&d, d.parent().unwrap(), true).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
    #[cfg(not(windows))]
    #[test]
    fn trash_link_keeps_target() {
        let d = std::env::temp_dir().join(format!("nib-trash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("keep")).unwrap();
        std::fs::write(d.join("keep").join("precious.txt"), "x").unwrap();
        let link = d.join("lnk");
        std::os::unix::fs::symlink(d.join("keep"), &link).unwrap();
        assert!(is_link(&link) && !is_link(&d.join("keep")));
        trash(&link).unwrap();
        assert!(!is_link(&link) && d.join("keep").join("precious.txt").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
    #[cfg(windows)]
    #[test]
    fn trash_roundtrip_and_link() {
        let d = std::env::temp_dir().join(format!("nib-trash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("keep")).unwrap();
        std::fs::write(d.join("keep").join("precious.txt"), "x").unwrap();
        std::fs::write(d.join("tệp tin 1.txt"), "x").unwrap();
        trash(&d.join("tệp tin 1.txt")).unwrap();
        assert!(!d.join("tệp tin 1.txt").exists());
        // a directory junction is removed as a link; its target survives
        let link = d.join("lnk");
        let ok = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(d.join("keep")).output().map(|o| o.status.success()).unwrap_or(false);
        if ok {
            assert!(is_link(&link));
            trash(&link).unwrap();
            assert!(!link.exists() && d.join("keep").join("precious.txt").exists());
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}
