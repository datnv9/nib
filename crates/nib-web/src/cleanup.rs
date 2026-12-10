//! `nib uninstall`: remove every file and folder Nib created or downloaded, so only the exe is left.
//! Stops running web servers first (they hold state files), then deletes the data folders (settings, state files,
//! arm codes, audit log), the portable Git Nib downloaded, the portable-mode marker and stale temp folders.
//! Only these fixed locations are touched; a folder that is a junction / symlink is unlinked, never followed. In a data
//! folder only the files Nib writes are deleted, then the folder if it is empty: anything else in it is reported and kept.
use std::path::{Path, PathBuf};

fn exe_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default()
}

/// Every data folder Nib may use: portable (`nib-data` next to the exe), %APPDATA%\Nib (editor), %LOCALAPPDATA%\Nib
/// (web server when run on its own; also the fallback place of a downloaded Git).
pub fn data_dirs() -> Vec<PathBuf> {
    let mut v = vec![exe_dir().join("nib-data")];
    for var in ["APPDATA", "LOCALAPPDATA"] {
        if let Some(a) = std::env::var_os(var).filter(|a| !a.is_empty()) {
            v.push(PathBuf::from(a).join("Nib"));
        }
    }
    #[cfg(not(windows))]
    {
        v.extend(crate::sys::unix_data_dir());
        v.extend(crate::sys::unix_config_dir());
        // the pre-XDG fallback of older builds
        if let Some(h) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
            v.push(PathBuf::from(h).join(".local/share/nib"));
        }
    }
    v.dedup();
    let mut seen = std::collections::HashSet::new();
    v.retain(|p| seen.insert(p.clone()));
    v
}

/// Folders and files deleted whole (the downloaded Git, its leftovers, the portable marker). Data folders are
/// cleaned afterwards by `clean_data_dir`.
pub fn targets() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = vec![];
    for d in crate::gitbin::private_dirs() {
        let leaf = d.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        if let Some(parent) = d.parent() {
            v.push(parent.join(format!("{leaf}.part")));
            v.push(parent.join(format!("{leaf}.download.zip")));
        }
        v.push(d);
    }
    for f in ["nib.portable", "portable.flag"] {
        v.push(exe_dir().join(f));
    }
    v.extend(owned_desktop_targets(desktop_file(), icon_file()));
    v
}

/// Key Nib writes in the `[Desktop Entry]` group of nib.desktop: the path of the exe that wrote it. A nib.desktop without it
/// belongs to somebody else (a distro package, the user) and is never overwritten or deleted.
pub const OWNER_KEY: &str = "X-Nib-Owner";
/// Set to `1` when Nib also wrote the launcher icon, so uninstall may remove the icon together with the launcher.
pub const ICON_KEY: &str = "X-Nib-Icon";

/// Value of `key` in the `[Desktop Entry]` group of a .desktop file's text.
pub fn desktop_value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let mut in_entry = false;
    for l in text.lines() {
        let t = l.trim_end_matches('\r');
        if t.starts_with('[') {
            in_entry = t == "[Desktop Entry]";
        } else if in_entry {
            if let Some(v) = t.strip_prefix(key).and_then(|r| r.strip_prefix('=')) {
                return Some(v);
            }
        }
    }
    None
}

/// True when the nib.desktop at `p` carries the Nib owner marker.
pub fn owns_desktop(p: &Path) -> bool {
    std::fs::read_to_string(p).ok().and_then(|t| desktop_value(&t, OWNER_KEY).map(|v| !v.trim().is_empty())).unwrap_or(false)
}

/// The launcher is deleted only when it is Nib's own; the icon only together with it and only when Nib wrote it.
fn owned_desktop_targets(desktop: Option<PathBuf>, icon: Option<PathBuf>) -> Vec<PathBuf> {
    let mut v = vec![];
    if let Some(d) = desktop {
        if owns_desktop(&d) {
            let with_icon = std::fs::read_to_string(&d).ok().and_then(|t| desktop_value(&t, ICON_KEY).map(|x| x.trim() == "1")).unwrap_or(false);
            v.push(d);
            if with_icon {
                v.extend(icon);
            }
        }
    }
    v
}

/// Linux "Default editor": the launcher `~/.local/share/applications/nib.desktop` the desktop app writes (assoc.rs).
/// The `xdg-mime` defaults it set live in `mimeapps.list` and are put back by `--unassociate` (part of `nib uninstall`).
pub fn desktop_file() -> Option<PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    env("XDG_DATA_HOME").filter(|p| p.is_absolute()).or_else(|| env("HOME").map(|h| h.join(".local/share"))).map(|d| d.join("applications/nib.desktop"))
}

/// Linux "Default editor" also installs the launcher icon (`Icon=nib` in nib.desktop): `~/.local/share/icons/hicolor/512x512/apps/nib.png`.
pub fn icon_file() -> Option<PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    env("XDG_DATA_HOME").filter(|p| p.is_absolute()).or_else(|| env("HOME").map(|h| h.join(".local/share"))).map(|d| d.join("icons/hicolor/512x512/apps/nib.png"))
}

/// A file name Nib writes in a data folder.
pub fn is_nib_file(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    matches!(n.as_str(), "settings.ini" | "audit.log" | "assoc-previous.txt")
        || n == crate::gitbin::WINGET_MARKER
        || (n.starts_with("server-") && n.ends_with(".json"))
        || (n.starts_with("arm-code-") && n.ends_with(".txt"))
}

/// Delete Nib's own files in `d`, then `d` itself when nothing else is left. Report lines; Err lines are failures.
pub fn clean_data_dir(d: &Path) -> Vec<Result<String, String>> {
    let mut out = vec![];
    if is_link(d) {
        return vec![remove_path(d).map(|_| format!("Deleted the link {}", d.display()))];
    }
    let Ok(rd) = std::fs::read_dir(d) else { return out };
    let mut other = vec![];
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let file = e.file_type().map(|t| t.is_file()).unwrap_or(false);
        if file && is_nib_file(&name) {
            if let Err(m) = remove_path(&e.path()) {
                out.push(Err(m));
            }
        } else {
            other.push(name);
        }
    }
    if other.is_empty() {
        match std::fs::remove_dir(d) {
            Ok(()) => out.push(Ok(format!("Deleted {}", d.display()))),
            Err(e) => out.push(Err(format!("Could not delete {}: {e}", d.display()))),
        }
    } else {
        other.sort();
        out.push(Ok(format!("Cleaned {} (kept what Nib did not create: {})", d.display(), other.join(", "))));
    }
    out
}

fn is_link(p: &Path) -> bool {
    std::fs::symlink_metadata(p).map(|m| m.file_type().is_symlink() || reparse(&m)).unwrap_or(false)
}

#[cfg(windows)]
fn reparse(m: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    m.file_attributes() & 0x400 != 0
}

#[cfg(not(windows))]
fn reparse(_m: &std::fs::Metadata) -> bool {
    false
}

/// Delete one path (file, folder tree, or just the link). A few retries: Explorer / antivirus may hold a file briefly.
pub fn remove_path(p: &Path) -> Result<bool, String> {
    let Ok(m) = std::fs::symlink_metadata(p) else { return Ok(false) };
    let mut last = String::new();
    for i in 0..20 {
        let r = if is_link(p) {
            std::fs::remove_dir(p).or_else(|_| std::fs::remove_file(p))
        } else if m.is_dir() {
            std::fs::remove_dir_all(p)
        } else {
            std::fs::remove_file(p)
        };
        match r {
            Ok(()) => return Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(true),
            Err(e) => last = e.to_string(),
        }
        if i < 19 {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    Err(format!("Could not delete {}: {last}", p.display()))
}

/// Temp folders of Nib processes that are gone (`nib-wv-<pid>` WebView2 data, `nibweb-cmp-<pid>-*` scratch).
fn stale_temp() -> Vec<PathBuf> {
    let tmp = std::env::temp_dir();
    let Ok(rd) = std::fs::read_dir(&tmp) else { return vec![] };
    let me = std::process::id();
    rd.flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            let pid = n.strip_prefix("nib-wv-").or_else(|| n.strip_prefix("nibweb-cmp-")).map(|r| r.split('-').next().unwrap_or(""))?;
            let pid: u32 = pid.parse().ok().filter(|_| pid.bytes().all(|b| b.is_ascii_digit()))?;
            (pid != me && !crate::sys::pid_alive(pid)).then(|| e.path())
        })
        .collect()
}

/// Run the whole clean-up. Returns (report lines, every step succeeded).
pub fn remove_all() -> (Vec<String>, bool) {
    let mut out = vec![];
    let mut ok = true;
    let mut winget = false;
    for d in data_dirs() {
        for r in crate::cli::stop_all_in(&d) {
            match r {
                Ok(m) => out.push(format!("Web server {m}")),
                Err(m) => {
                    ok = false;
                    out.push(m)
                }
            }
        }
        winget |= d.join(crate::gitbin::WINGET_MARKER).is_file();
    }
    for p in targets() {
        match remove_path(&p) {
            Ok(true) => out.push(format!("Deleted {}", p.display())),
            Ok(false) => {}
            Err(e) => {
                ok = false;
                out.push(e)
            }
        }
    }
    for d in data_dirs() {
        for r in clean_data_dir(&d) {
            match r {
                Ok(m) => out.push(m),
                Err(m) => {
                    ok = false;
                    out.push(m)
                }
            }
        }
    }
    let n = stale_temp().iter().filter(|p| remove_path(p).unwrap_or(false)).count();
    if n > 0 {
        out.push(format!("Deleted {n} temporary folder(s) of closed Nib windows"));
    }
    crate::gitbin::refresh();
    if winget {
        out.push("Git for Windows was installed system-wide with winget and is kept (other programs may use it). Remove it with: winget uninstall --id Git.Git -e".into());
    }
    (out, ok)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_are_only_nib_locations() {
        for t in targets().into_iter().chain(data_dirs()) {
            let s = t.to_string_lossy().to_lowercase();
            assert!(s.contains("nib"), "{s}");
            assert!(t.parent().is_some() && t.components().count() > 2, "{s}");
        }
    }

    #[test]
    fn owner_marker_rule() {
        assert_eq!(desktop_value("[Desktop Entry]\nName=Nib\nX-Nib-Owner=/opt/nib\n", OWNER_KEY), Some("/opt/nib"));
        assert_eq!(desktop_value("[Desktop Entry]\r\nX-Nib-Owner=/a b\r\n", OWNER_KEY), Some("/a b"));
        assert_eq!(desktop_value("[Desktop Entry]\nName=Nib\n", OWNER_KEY), None);
        // only the [Desktop Entry] group counts
        assert_eq!(desktop_value("[Desktop Entry]\nName=Nib\n[Desktop Action x]\nX-Nib-Owner=/x\n", OWNER_KEY), None);
    }

    #[test]
    fn foreign_desktop_and_icon_are_never_targets() {
        let d = std::env::temp_dir().join(format!("nib-owner-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let (foreign, mine, icon) = (d.join("foreign.desktop"), d.join("mine.desktop"), d.join("nib.png"));
        std::fs::write(&foreign, "[Desktop Entry]\nName=Nib\nExec=nib %f\n").unwrap();
        std::fs::write(&mine, "[Desktop Entry]\nName=Nib\nX-Nib-Owner=/x/nib\nX-Nib-Icon=1\n").unwrap();
        std::fs::write(&icon, "png").unwrap();
        assert!(owned_desktop_targets(Some(foreign.clone()), Some(icon.clone())).is_empty());
        assert!(owned_desktop_targets(Some(d.join("missing.desktop")), Some(icon.clone())).is_empty());
        assert_eq!(owned_desktop_targets(Some(mine.clone()), Some(icon.clone())), vec![mine.clone(), icon.clone()]);
        std::fs::write(&mine, "[Desktop Entry]\nX-Nib-Owner=/x/nib\n").unwrap();
        assert_eq!(owned_desktop_targets(Some(mine.clone()), Some(icon)), vec![mine]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn data_dir_keeps_foreign_files() {
        let d = std::env::temp_dir().join(format!("nib-clean-data-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("mine")).unwrap();
        for f in ["settings.ini", "audit.log", "server-123.json", "arm-code-123.txt", "notes.txt"] {
            std::fs::write(d.join(f), "x").unwrap();
        }
        let r = clean_data_dir(&d);
        assert!(r.iter().all(|x| x.is_ok()), "{r:?}");
        let left: Vec<String> = std::fs::read_dir(&d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!({ let mut l = left; l.sort(); l }, vec!["mine".to_string(), "notes.txt".to_string()]);
        std::fs::remove_dir_all(d.join("mine")).unwrap();
        std::fs::remove_file(d.join("notes.txt")).unwrap();
        std::fs::write(d.join("settings.ini"), "x").unwrap();
        let r = clean_data_dir(&d);
        assert!(!d.exists(), "{r:?}");
    }

    #[test]
    fn remove_path_deletes_trees_and_unlinks_without_following() {
        let base = std::env::temp_dir().join(format!("nib-clean-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let keep = base.join("keep");
        std::fs::create_dir_all(&keep).unwrap();
        std::fs::write(keep.join("k.txt"), "x").unwrap();
        let tree = base.join("tree");
        std::fs::create_dir_all(tree.join("a/b")).unwrap();
        std::fs::write(tree.join("a/b/f.txt"), "x").unwrap();
        assert_eq!(remove_path(&tree), Ok(true));
        assert!(!tree.exists());
        assert_eq!(remove_path(&tree), Ok(false));
        #[cfg(windows)]
        {
            let link = base.join("link");
            let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(&keep).output().map(|o| o.status.success()).unwrap_or(false);
            if made {
                assert_eq!(remove_path(&link), Ok(true));
                assert!(!link.exists() && keep.join("k.txt").is_file(), "junction target must survive");
            }
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
