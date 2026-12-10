//! "Default editor": per-user file associations (HKCU only, no admin, fully undone by `--unassociate` / purge).
//!
//! What Windows allows: a program may register itself for a file type and set the per-user default (the default
//! value of `HKCU\Software\Classes\.ext`), which double-click uses unless the user has picked an app for that type
//! (`...\Explorer\FileExts\.ext\UserChoice`, hash-protected; programs must not write it). For those types Nib is only
//! added to "Open with", and Windows Settings > Default apps > Nib lets the user switch them in one place.
//!
//! Keys written (all under HKCU):
//!   Software\Classes\Nib.<ext>                      ProgID: type name, icon, shell\open\command = "nib.exe" "%1"
//!   Software\Classes\.<ext>\OpenWithProgids         value Nib.<ext> (Open with list)
//!   Software\Classes\.<ext>  (default)              = Nib.<ext> for the types Nib takes; an earlier per-user value is
//!                                                   saved in Software\Nib\Previous and put back on removal;
//!                                                   keys Nib created are listed in Software\Nib\Created
//!   Software\Classes\Applications\nib.exe           FriendlyAppName, SupportedTypes, open command
//!   Software\Nib\Capabilities + Software\RegisteredApplications\Nib   (Settings > Default apps lists Nib)
#![cfg_attr(not(windows), allow(dead_code))]
use crate::{branding, sys};
use std::path::Path;
#[cfg(windows)]
pub use win::*;
#[cfg(not(windows))]
pub use unix::*;

/// Types Nib offers to open: (extension without dot, type name). Order = order in reports.
const TYPES: &[(&str, &str)] = &[
    // text and docs
    ("txt", "Text"), ("log", "Log"), ("md", "Markdown"), ("markdown", "Markdown"), ("mdx", "MDX"), ("rst", "reStructuredText"),
    ("adoc", "AsciiDoc"), ("tex", "TeX"), ("mmd", "Mermaid"), ("mermaid", "Mermaid"),
    // data and config
    ("json", "JSON"), ("jsonc", "JSON with comments"), ("json5", "JSON5"), ("jsonl", "JSON Lines"), ("ndjson", "JSON Lines"),
    ("yaml", "YAML"), ("yml", "YAML"), ("toml", "TOML"), ("ini", "INI"), ("cfg", "Config"), ("conf", "Config"),
    ("properties", "Properties"), ("env", "Environment"), ("editorconfig", "EditorConfig"), ("gitignore", "Git ignore"),
    ("gitattributes", "Git attributes"), ("gitmodules", "Git modules"), ("dockerignore", "Docker ignore"), ("dockerfile", "Dockerfile"),
    ("xml", "XML"), ("xsd", "XML Schema"), ("xsl", "XSLT"), ("xslt", "XSLT"), ("sql", "SQL"), ("graphql", "GraphQL"), ("gql", "GraphQL"),
    ("proto", "Protocol Buffers"), ("diff", "Diff"), ("patch", "Patch"), ("csv", "CSV"), ("tsv", "TSV"),
    // code
    ("rs", "Rust"), ("go", "Go"), ("c", "C"), ("h", "C header"), ("cc", "C++"), ("cpp", "C++"), ("cxx", "C++"), ("hpp", "C++ header"),
    ("hh", "C++ header"), ("hxx", "C++ header"), ("ino", "Arduino"), ("cs", "C#"), ("csx", "C# script"), ("fs", "F#"), ("fsx", "F# script"),
    ("vb", "Visual Basic"), ("java", "Java"), ("kt", "Kotlin"), ("kts", "Kotlin script"), ("scala", "Scala"), ("groovy", "Groovy"),
    ("gradle", "Gradle"), ("swift", "Swift"), ("dart", "Dart"), ("py", "Python"), ("pyw", "Python"), ("pyi", "Python stub"),
    ("rb", "Ruby"), ("php", "PHP"), ("pl", "Perl"), ("pm", "Perl module"), ("lua", "Lua"), ("r", "R"), ("jl", "Julia"),
    ("ex", "Elixir"), ("exs", "Elixir script"), ("erl", "Erlang"), ("hs", "Haskell"), ("ml", "OCaml"), ("clj", "Clojure"),
    ("zig", "Zig"), ("nim", "Nim"), ("cmake", "CMake"), ("mk", "Makefile"),
    ("sh", "Shell script"), ("bash", "Bash script"), ("zsh", "Zsh script"), ("fish", "Fish script"),
    ("ps1", "PowerShell"), ("psm1", "PowerShell module"), ("psd1", "PowerShell data"), ("bat", "Batch"), ("cmd", "Batch"),
    ("reg", "Registry"), ("vbs", "VBScript"),
    ("js", "JavaScript"), ("mjs", "JavaScript"), ("cjs", "JavaScript"), ("jsx", "JavaScript JSX"), ("ts", "TypeScript"),
    ("mts", "TypeScript"), ("cts", "TypeScript"), ("tsx", "TypeScript JSX"), ("vue", "Vue"), ("svelte", "Svelte"), ("astro", "Astro"),
    ("css", "CSS"), ("scss", "SCSS"), ("sass", "Sass"), ("less", "Less"),
    // other apps usually own these: Open with only
    ("html", "HTML"), ("htm", "HTML"), ("xhtml", "XHTML"), ("svg", "SVG"), ("db", "Database"), ("sqlite", "SQLite"), ("sqlite3", "SQLite"),
];

/// Never made the default: browsers, Excel and SQLite tools own these; double-click on bat/cmd/reg/vbs runs or merges them.
const OPEN_ONLY: &[&str] = &["html", "htm", "xhtml", "svg", "csv", "tsv", "db", "sqlite", "sqlite3", "bat", "cmd", "reg", "vbs"];
/// Scripts whose registered handler runs them on double-click: Nib takes them only when nothing is registered.
const RUNNABLE: &[&str] = &["py", "pyw", "js", "mjs", "cjs", "sh", "bash", "zsh", "fish", "ps1", "psm1", "rb", "pl", "php", "lua"];

/// What install does with one type's double-click default.
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Take { Default, OpenOnly, KeepRunner }

/// `handler` = the merged HKCR default of `.ext` (empty when nothing is registered).
pub fn take(ext: &str, handler: &str) -> Take {
    if OPEN_ONLY.contains(&ext) { return Take::OpenOnly; }
    if RUNNABLE.contains(&ext) && !handler.is_empty() && !is_ours(handler) { return Take::KeepRunner; }
    Take::Default
}

fn progid(ext: &str) -> String { format!("{}.{ext}", branding::APP_NAME) }
fn is_ours(progid: &str) -> bool {
    progid.len() > branding::APP_NAME.len() + 1 && progid[..branding::APP_NAME.len() + 1].eq_ignore_ascii_case(&format!("{}.", branding::APP_NAME))
}
fn cls(sub: &str) -> String { format!(r"Software\Classes\{sub}") }
fn app_key() -> String { cls(&format!(r"Applications\{}", branding::EXE_NAME)) }
fn root_key() -> String { format!(r"Software\{}", branding::APP_NAME) }
fn caps_key() -> String { format!(r"{}\Capabilities", root_key()) }
fn prev_key() -> String { format!(r"{}\Previous", root_key()) }
/// Names (".ext", ".ext\OpenWithProgids") of the Classes keys install created: removal deletes only those, when empty.
fn created_key() -> String { format!(r"{}\Created", root_key()) }
const REG_APPS: &str = r"Software\RegisteredApplications";

/// The open command for this exe.
fn open_cmd(exe: &str) -> String { format!("\"{exe}\" \"%1\"") }

/// Path in a command line that starts with a quoted (or bare) exe path.
pub fn cmd_exe(cmd: &str) -> String {
    let c = cmd.trim();
    match c.strip_prefix('"') { Some(r) => r.split('"').next().unwrap_or("").to_string(), None => c.split(' ').next().unwrap_or("").to_string() }
}

// ---------------- install / remove ----------------
pub struct Report {
    pub nib: Vec<&'static str>, pub ask: Vec<&'static str>, pub chosen: Vec<(&'static str, String)>,
    pub runner: Vec<(&'static str, String)>, pub open_only: Vec<&'static str>,
}

impl Report {
    /// Some types still need the user's OK in Windows (Settings or the one-time "Select an app" box).
    pub fn blocked(&self) -> bool { cfg!(windows) && (!self.chosen.is_empty() || !self.ask.is_empty()) }
}

#[cfg(windows)]
impl Report {
    pub fn text(&self) -> String {
        let dots = |v: &[&str], max: usize| {
            let mut s = v.iter().take(max).map(|e| format!(".{e}")).collect::<Vec<_>>().join(" ");
            if v.len() > max { s += &format!(" and {} more", v.len() - max); }
            s
        };
        let grouped = |v: &[(&str, String)]| {
            let mut g: Vec<(String, Vec<&str>)> = vec![];
            for (e, app) in v { match g.iter_mut().find(|x| &x.0 == app) { Some(x) => x.1.push(e), None => g.push((app.clone(), vec![e])) } }
            g.iter().map(|(a, es)| format!("  {a}: {}", dots(es, 12))).collect::<Vec<_>>().join("\n")
        };
        let mut t = format!("Double-click opens {} file types in {}: {}.", self.nib.len(), branding::APP_NAME, dots(&self.nib, 18));
        if !self.ask.is_empty() {
            t += &format!("\n\nOther apps are registered for these, so Windows asks you once: the first double-click shows \"Select an app\"; pick {} and Always:\n  {}",
                branding::APP_NAME, dots(&self.ask, 24));
        }
        if !self.chosen.is_empty() {
            t += &format!("\n\nYou picked another app for these, and Windows lets only you change that:\n{}", grouped(&self.chosen));
        }
        if self.blocked() {
            t += &format!("\nOr do it all in one place: Windows Settings > Apps > Default apps > {}, then choose {} for each type.", branding::APP_NAME, branding::APP_NAME);
        }
        if !self.runner.is_empty() {
            t += &format!("\n\nScripts stay with the program that runs or opens them now (Nib is in right-click > Open with):\n{}", grouped(&self.runner));
        }
        if !self.open_only.is_empty() { t += &format!("\n\nIn Open with only: {}.", dots(&self.open_only, 18)); }
        t + &format!("\n\nEach double-click opens a new {} window.", branding::APP_NAME)
    }
}

#[cfg(windows)]
mod win {
use super::*;
// ---------------- Win32 registry (advapi32), HKCU only ----------------
#[link(name = "advapi32")]
extern "system" {
    fn RegCreateKeyExW(h: isize, sub: *const u16, rsv: u32, class: *const u16, opt: u32, sam: u32, sa: *const u8, out: *mut isize, disp: *mut u32) -> i32;
    fn RegOpenKeyExW(h: isize, sub: *const u16, opt: u32, sam: u32, out: *mut isize) -> i32;
    fn RegQueryValueExW(h: isize, name: *const u16, rsv: *mut u32, ty: *mut u32, data: *mut u8, len: *mut u32) -> i32;
    fn RegSetValueExW(h: isize, name: *const u16, rsv: u32, ty: u32, data: *const u8, len: u32) -> i32;
    fn RegDeleteValueW(h: isize, name: *const u16) -> i32;
    fn RegDeleteTreeW(h: isize, sub: *const u16) -> i32;
    fn RegDeleteKeyW(h: isize, sub: *const u16) -> i32;
    fn RegQueryInfoKeyW(h: isize, class: *mut u16, cls_len: *mut u32, rsv: *mut u32, sub_keys: *mut u32, max_sub: *mut u32, max_cls: *mut u32,
        values: *mut u32, max_name: *mut u32, max_val: *mut u32, sd: *mut u32, ft: *mut u64) -> i32;
    fn RegCloseKey(h: isize) -> i32;
}
#[link(name = "shlwapi")]
extern "system" { fn AssocQueryStringW(flags: u32, s: u32, assoc: *const u16, extra: *const u16, out: *mut u16, len: *mut u32) -> i32; }
#[link(name = "shell32")]
extern "system" {
    fn SHChangeNotify(ev: i32, flags: u32, a: *const u8, b: *const u8);
    fn ShellExecuteW(hwnd: isize, op: *const u16, file: *const u16, params: *const u16, dir: *const u16, show: i32) -> isize;
}

const HKCU: isize = 0x8000_0001u32 as i32 as isize;
const HKCR: isize = 0x8000_0000u32 as i32 as isize;
const READ: u32 = 0x2_0019;
const WRITE: u32 = 0x2_0006 | READ;
const REG_NONE: u32 = 0;
const REG_SZ: u32 = 1;

fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() }

struct Key(isize);
impl Drop for Key { fn drop(&mut self) { unsafe { RegCloseKey(self.0); } } }

impl Key {
    fn open(root: isize, sub: &str, sam: u32) -> Option<Key> {
        let mut h = 0isize;
        (unsafe { RegOpenKeyExW(root, wide(sub).as_ptr(), 0, sam, &mut h) } == 0).then_some(Key(h))
    }
    fn create(sub: &str) -> Result<Key, String> {
        let mut h = 0isize;
        let r = unsafe { RegCreateKeyExW(HKCU, wide(sub).as_ptr(), 0, std::ptr::null(), 0, WRITE, std::ptr::null(), &mut h, std::ptr::null_mut()) };
        if r == 0 { Ok(Key(h)) } else { Err(format!(r"cannot write HKCU\{sub} (error {r})")) }
    }
    /// REG_SZ / REG_EXPAND_SZ value ("" = default value); None when missing or of another type.
    fn get(&self, name: &str) -> Option<String> {
        let n = wide(name);
        let (mut ty, mut len) = (0u32, 0u32);
        if unsafe { RegQueryValueExW(self.0, n.as_ptr(), std::ptr::null_mut(), &mut ty, std::ptr::null_mut(), &mut len) } != 0 || !(ty == 1 || ty == 2) { return None; }
        let mut b = vec![0u8; len as usize + 2];
        let mut got = b.len() as u32;
        if unsafe { RegQueryValueExW(self.0, n.as_ptr(), std::ptr::null_mut(), &mut ty, b.as_mut_ptr(), &mut got) } != 0 { return None; }
        let mut u: Vec<u16> = b[..got as usize].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        while u.last() == Some(&0) { u.pop(); }
        Some(String::from_utf16_lossy(&u))
    }
    fn has(&self, name: &str) -> bool {
        unsafe { RegQueryValueExW(self.0, wide(name).as_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) == 0 }
    }
    fn set(&self, name: &str, v: &str) -> Result<(), String> {
        let b: Vec<u8> = wide(v).iter().flat_map(|c| c.to_le_bytes()).collect();
        let r = unsafe { RegSetValueExW(self.0, wide(name).as_ptr(), 0, REG_SZ, b.as_ptr(), b.len() as u32) };
        if r == 0 { Ok(()) } else { Err(format!("cannot write registry value {name} (error {r})")) }
    }
    fn set_none(&self, name: &str) -> Result<(), String> {
        let r = unsafe { RegSetValueExW(self.0, wide(name).as_ptr(), 0, REG_NONE, std::ptr::null(), 0) };
        if r == 0 { Ok(()) } else { Err(format!("cannot write registry value {name} (error {r})")) }
    }
    fn del(&self, name: &str) -> bool { unsafe { RegDeleteValueW(self.0, wide(name).as_ptr()) == 0 } }
    /// (sub keys, values)
    fn counts(&self) -> (u32, u32) {
        let (mut k, mut v) = (0u32, 0u32);
        let n = std::ptr::null_mut();
        unsafe { RegQueryInfoKeyW(self.0, std::ptr::null_mut(), n, n, &mut k, n, n, &mut v, n, n, n, std::ptr::null_mut()) };
        (k, v)
    }
}

fn hkcu(sub: &str) -> Option<Key> { Key::open(HKCU, sub, READ) }
fn hkcu_w(sub: &str) -> Option<Key> { Key::open(HKCU, sub, WRITE) }
/// Delete an HKCU key with everything below it; true when it existed and is gone.
fn delete_tree(sub: &str) -> bool {
    if hkcu(sub).is_none() { return false; }
    unsafe { RegDeleteTreeW(HKCU, wide(sub).as_ptr()); RegDeleteKeyW(HKCU, wide(sub).as_ptr()); }
    hkcu(sub).is_none()
}
/// Delete an HKCU key only when it holds nothing at all (no values, no sub keys).
fn delete_if_empty(sub: &str) {
    let empty = hkcu(sub).map(|k| k.counts() == (0, 0)).unwrap_or(false);
    if empty { unsafe { RegDeleteKeyW(HKCU, wide(sub).as_ptr()); } }
}
fn set_default(sub: &str, v: &str) -> Result<(), String> { Key::create(sub)?.set("", v) }

/// Merged (HKCU over HKLM) handler ProgID of `.ext`, "" when none.
fn hkcr_default(ext: &str) -> String { Key::open(HKCR, &format!(".{ext}"), READ).and_then(|k| k.get("")).unwrap_or_default() }

/// AssocQueryString for `.ext`; `assoc_raw` takes any key (an extension or a ProgID).
fn assoc_str(ext: &str, what: u32) -> Option<String> { assoc_raw(&format!(".{ext}"), what) }
fn assoc_raw(key: &str, what: u32) -> Option<String> {
    let a = wide(key);
    let mut buf = vec![0u16; 2048];
    let mut len = buf.len() as u32;
    // ASSOCF_NOTRUNCATE
    let r = unsafe { AssocQueryStringW(0x20, what, a.as_ptr(), std::ptr::null(), buf.as_mut_ptr(), &mut len) };
    if r != 0 { return None; }
    let s = String::from_utf16_lossy(&buf[..len.saturating_sub(1) as usize]);
    (!s.trim().is_empty()).then_some(s)
}

/// What double-click does with `.ext` right now (Windows' own answer, user choice included).
#[derive(Debug, Clone, PartialEq)]
pub enum Opens {
    Nib,
    /// The user picked this app in Windows (UserChoice): only the user can change it, in Settings or Open with.
    Chosen(String),
    /// No user choice, but Windows does not use Nib yet: another app is newer to it, or several apps are registered
    /// and Windows asks once ("Select an app") on the next double-click.
    Ask(String),
}

const FILE_EXTS: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts";

/// ProgID the user picked for `.ext` (Windows 11 keeps it in UserChoiceLatest, older builds in UserChoice).
fn user_choice(ext: &str) -> Option<String> {
    hkcu(&format!(r"{FILE_EXTS}\.{ext}\UserChoiceLatest\ProgId")).and_then(|k| k.get("ProgId"))
        .or_else(|| hkcu(&format!(r"{FILE_EXTS}\.{ext}\UserChoice")).and_then(|k| k.get("ProgId")))
        .filter(|s| !s.is_empty())
}

/// Readable app name for a ProgID ("Notepad", "Visual Studio Code"), else the ProgID itself.
fn app_name(progid: &str) -> String {
    if progid.is_empty() || progid.eq_ignore_ascii_case("Unknown") { return "Windows asks".into(); }
    assoc_raw(progid, 4).unwrap_or_else(|| progid.to_string())
}

pub fn opens(ext: &str) -> Opens {
    if let Some(uc) = user_choice(ext) { return if is_ours(&uc) { Opens::Nib } else { Opens::Chosen(app_name(&uc)) }; }
    // ASSOCSTR_PROGID = 20: what the shell would use for a double-click now.
    let pid = assoc_str(ext, 20).unwrap_or_default();
    if is_ours(&pid) { Opens::Nib } else { Opens::Ask(app_name(&pid)) }
}

fn notify() { unsafe { SHChangeNotify(0x0800_0000, 0, std::ptr::null(), std::ptr::null()); } } // SHCNE_ASSOCCHANGED

/// Is Nib registered as a default-app candidate (any copy)?
pub fn registered() -> bool { hkcu(REG_APPS).map(|k| k.has(branding::APP_NAME)).unwrap_or(false) || hkcu(&app_key()).is_some() }

/// exe the registration points at (Applications\nib.exe open command), if any.
fn registered_exe() -> Option<String> {
    hkcu(&format!(r"{}\shell\open\command", app_key())).and_then(|k| k.get("")).map(|c| cmd_exe(&c)).filter(|s| !s.is_empty())
}

fn same_path(a: &str, b: &str) -> bool { a.trim_end_matches('\\').eq_ignore_ascii_case(b.trim_end_matches('\\')) }

/// Current state of every type (reads only).
pub fn report() -> Report {
    let mut r = Report { nib: vec![], ask: vec![], chosen: vec![], runner: vec![], open_only: vec![] };
    for &(ext, _) in TYPES {
        match (opens(ext), take(ext, &hkcr_default(ext))) {
            (Opens::Nib, _) => r.nib.push(ext),
            (Opens::Chosen(a) | Opens::Ask(a), Take::KeepRunner) => r.runner.push((ext, a)),
            (_, Take::OpenOnly) => r.open_only.push(ext),
            (Opens::Chosen(a), Take::Default) => r.chosen.push((ext, a)),
            (Opens::Ask(_), Take::Default) => r.ask.push(ext),
        }
    }
    r
}

/// Register Nib for every type in TYPES and make it the per-user default where Windows allows it.
pub fn install() -> Result<Report, String> {
    let exe = sys::exe().to_string_lossy().into_owned();
    if exe.is_empty() { return Err("cannot find the path of this program".into()); }
    let cmd = open_cmd(&exe);
    let icon = format!("\"{exe}\",0");
    let app = Key::create(&app_key())?;
    app.set("FriendlyAppName", branding::APP_NAME)?;
    set_default(&format!(r"{}\DefaultIcon", app_key()), &icon)?;
    set_default(&format!(r"{}\shell\open\command", app_key()), &cmd)?;
    let sup = Key::create(&format!(r"{}\SupportedTypes", app_key()))?;
    let caps = Key::create(&caps_key())?;
    caps.set("ApplicationName", branding::APP_NAME)?;
    caps.set("ApplicationDescription", "Tiny code editor")?;
    caps.set("ApplicationIcon", &icon)?;
    let fa = Key::create(&format!(r"{}\FileAssociations", caps_key()))?;
    for &(ext, name) in TYPES {
        let pid = progid(ext);
        let pk = Key::create(&cls(&pid))?;
        pk.set("", &format!("{name} file"))?;
        set_default(&cls(&format!(r"{pid}\DefaultIcon")), &icon)?;
        set_default(&cls(&format!(r"{pid}\shell\open\command")), &cmd)?;
        let (en, on) = (format!(".{ext}"), format!(r".{ext}\OpenWithProgids"));
        for n in [&en, &on] {
            if hkcu(&cls(n)).is_none() { Key::create(&created_key())?.set(n, "")?; }
        }
        Key::create(&cls(&on))?.set_none(&pid)?;
        sup.set(&format!(".{ext}"), "")?;
        fa.set(&format!(".{ext}"), &pid)?;
        if take(ext, &hkcr_default(ext)) != Take::Default { continue; }
        let ek = Key::create(&cls(&format!(".{ext}")))?;
        let cur = ek.get("").unwrap_or_default();
        if cur.eq_ignore_ascii_case(&pid) { continue; }
        if !cur.is_empty() && !is_ours(&cur) {
            let pv = Key::create(&prev_key())?;
            if !pv.has(&format!(".{ext}")) { pv.set(&format!(".{ext}"), &cur)?; }
        }
        ek.set("", &pid)?;
    }
    Key::create(REG_APPS)?.set(branding::APP_NAME, &caps_key())?;
    notify();
    Ok(report())
}

/// Remove everything `install` wrote and put back saved per-user defaults. A registration that points at another
/// copy of nib.exe that still exists is left alone unless `force`.
pub fn uninstall(force: bool) -> Result<String, String> {
    let me = sys::exe().to_string_lossy().into_owned();
    if let Some(other) = registered_exe() {
        if !force && !same_path(&other, &me) && Path::new(&other).is_file() {
            return Ok(format!("File types are registered by another copy ({other}); left them. Run `--unassociate --force` to remove anyway"));
        }
    }
    let prev = hkcu(&prev_key());
    let made = hkcu(&created_key());
    let ours = |n: &str| made.as_ref().map(|k| k.has(n)).unwrap_or(false);
    let mut n = 0;
    for &(ext, _) in TYPES {
        let pid = progid(ext);
        let ek_name = cls(&format!(".{ext}"));
        if let Some(ek) = hkcu_w(&ek_name) {
            if ek.get("").map(|v| v.eq_ignore_ascii_case(&pid)).unwrap_or(false) {
                match prev.as_ref().and_then(|p| p.get(&format!(".{ext}"))).filter(|v| !v.is_empty()) {
                    Some(v) => { ek.set("", &v)?; }
                    None => { ek.del(""); }
                }
            }
        }
        let ow = cls(&format!(r".{ext}\OpenWithProgids"));
        if let Some(k) = hkcu_w(&ow) { if k.del(&pid) { n += 1; } }
        if ours(&format!(r".{ext}\OpenWithProgids")) { delete_if_empty(&ow); }
        if ours(&format!(".{ext}")) { delete_if_empty(&ek_name); }
        if delete_tree(&cls(&pid)) { n += 1; }
    }
    drop(prev);
    drop(made);
    let mut any = n > 0;
    if let Some(k) = hkcu_w(REG_APPS) { if k.del(branding::APP_NAME) { any = true; } }
    if delete_tree(&app_key()) { any = true; }
    if delete_tree(&root_key()) { any = true; }
    notify();
    Ok(if any { format!("Removed {}'s file type registrations; earlier defaults are back", branding::APP_NAME) } else { "File types were not registered".into() })
}

/// One line for --status / About.
pub fn summary() -> String {
    if !registered() { return "not registered".into(); }
    let r = report();
    let who = match registered_exe() {
        Some(e) if same_path(&e, &sys::exe().to_string_lossy()) => "this copy".to_string(),
        Some(e) if !Path::new(&e).is_file() => format!("a moved or deleted copy ({e}); --unassociate removes it"),
        Some(e) => format!("another copy ({e})"),
        None => "partial".into(),
    };
    format!("registered ({who}): {} types open in {}, {} wait for your OK in Windows, {} picked for another app", r.nib.len(), branding::APP_NAME, r.ask.len(), r.chosen.len())
}

/// Windows Settings at Nib's default-apps page (Windows 11), or the Default apps page.
pub fn open_settings() -> bool {
    let u = if sys::win_build() >= 22000 { format!("ms-settings:defaultapps?registeredAppUser={}", branding::APP_NAME) } else { "ms-settings:defaultapps".to_string() };
    unsafe { ShellExecuteW(0, wide("open").as_ptr(), wide(&u).as_ptr(), std::ptr::null(), std::ptr::null(), 1) > 32 }
}

}

// ---------------- Linux: nib.desktop + xdg-mime (user scope only) ----------------
// Writes ~/.local/share/applications/nib.desktop and sets per-user defaults with `xdg-mime default` (stored by the desktop
// environment in ~/.config/mimeapps.list). The defaults that were there before are saved in <data dir>/assoc-previous.txt
// and put back by `--unassociate`; both files are listed in `nib_web::cleanup`. macOS has no equivalent here (not offered).
#[cfg(not(windows))]
mod unix {
    use super::*;
    use std::process::{Command, Stdio};

    const DESKTOP: &str = "nib.desktop";
    /// Launcher icon (`Icon=nib`), written to ~/.local/share/icons/hicolor/512x512/apps/nib.png (listed in `nib_web::cleanup`).
    const ICON_PNG: &[u8] = include_bytes!("../../../assets/icon/app-512.png");
    /// Line in assoc-previous.txt: `xdg-mime` created ~/.config/mimeapps.list (it did not exist), so uninstall may delete it
    /// again once only the empty "[Default Applications]" header is left.
    const MADE_MIMEAPPS: &str = "#made-mimeapps";
    /// (extension, shared-mime-info type): the common types Nib offers to open. A type is made the default under the same
    /// rules as on Windows (`take`): browsers/spreadsheets stay, scripts someone already runs stay.
    const MIMES: &[(&str, &str)] = &[
        ("txt", "text/plain"), ("log", "text/x-log"), ("md", "text/markdown"), ("markdown", "text/markdown"), ("rst", "text/x-rst"),
        ("tex", "text/x-tex"), ("json", "application/json"), ("yaml", "application/yaml"), ("yml", "application/yaml"),
        ("toml", "application/toml"), ("xml", "application/xml"), ("sql", "application/sql"), ("diff", "text/x-patch"), ("patch", "text/x-patch"),
        ("rs", "text/rust"), ("go", "text/x-go"), ("c", "text/x-csrc"), ("h", "text/x-chdr"), ("cpp", "text/x-c++src"), ("cc", "text/x-c++src"),
        ("cxx", "text/x-c++src"), ("hpp", "text/x-c++hdr"), ("hh", "text/x-c++hdr"), ("cs", "text/x-csharp"), ("java", "text/x-java"),
        ("kt", "text/x-kotlin"), ("scala", "text/x-scala"), ("swift", "text/x-swift"), ("lua", "text/x-lua"), ("cmake", "text/x-cmake"),
        ("mk", "text/x-makefile"), ("css", "text/css"),
        ("py", "text/x-python"), ("sh", "application/x-shellscript"), ("rb", "application/x-ruby"), ("pl", "application/x-perl"),
        ("php", "application/x-php"), ("js", "text/javascript"),
        ("html", "text/html"), ("svg", "image/svg+xml"), ("csv", "text/csv"),
    ];

    fn data_home() -> Option<std::path::PathBuf> {
        let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(std::path::PathBuf::from);
        env("XDG_DATA_HOME").filter(|p| p.is_absolute()).or_else(|| env("HOME").map(|h| h.join(".local/share")))
    }
    fn mimeapps() -> Option<std::path::PathBuf> {
        let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(std::path::PathBuf::from);
        env("XDG_CONFIG_HOME").filter(|p| p.is_absolute()).or_else(|| env("HOME").map(|h| h.join(".config"))).map(|d| d.join("mimeapps.list"))
    }
    fn prev_file() -> std::path::PathBuf { sys::data_dir().join("assoc-previous.txt") }

    fn run(name: &str, args: &[&str]) -> Option<String> {
        let o = Command::new(name).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
        o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
    }
    fn have(name: &str) -> bool { sys::find_exe(name).is_some() }
    fn current(mime: &str) -> String { run("xdg-mime", &["query", "default", mime]).unwrap_or_default() }
    fn app_name(desktop: &str) -> String { if desktop.is_empty() { "none".into() } else { desktop.trim_end_matches(".desktop").to_string() } }

    fn mimes() -> Vec<&'static str> {
        let mut v: Vec<&str> = vec![];
        for &(_, m) in MIMES { if !v.contains(&m) { v.push(m); } }
        v
    }

    /// Exec value: the path in double quotes, the characters the Desktop Entry spec reserves escaped.
    pub(super) fn exec_line(exe: &str) -> String {
        let mut q = String::from("\"");
        for c in exe.chars() {
            match c { '"' | '`' | '$' => { q.push_str("\\\\"); q.push(c); } '\\' => q.push_str("\\\\\\\\"), '%' => q.push_str("%%"), _ => q.push(c) }
        }
        q + "\" %f"
    }
    /// Inverse of `exec_line` for the program path.
    pub(super) fn exec_path(line: &str) -> String {
        let Some(r) = line.trim().strip_prefix('"') else { return line.split(' ').next().unwrap_or("").to_string() };
        let (mut out, mut it) = (String::new(), r.chars().peekable());
        while let Some(c) = it.next() {
            match c {
                '"' => break,
                '\\' => { let mut n = 1; while it.peek() == Some(&'\\') { it.next(); n += 1; } let ch = if matches!(it.peek(), Some('"' | '`' | '$')) { it.next() } else { None };
                          let units: usize = n / 2;
                          match ch { Some(ch) => { out.push_str(&"\\".repeat(units.saturating_sub(1) / 2)); out.push(ch); } None => out.push_str(&"\\".repeat(units / 2)) } }
                '%' if it.peek() == Some(&'%') => { it.next(); out.push('%'); }
                _ => out.push(c),
            }
        }
        out
    }

    /// `icon`: Nib wrote the launcher icon too (recorded so uninstall removes only what Nib wrote).
    pub(super) fn desktop_text(exe: &str, icon: bool) -> String {
        format!("[Desktop Entry]\nType=Application\nName={name}\nGenericName=Text Editor\nComment=Tiny code editor\nExec={exec}\nIcon=nib\nTerminal=false\nCategories=Utility;TextEditor;Development;\nStartupWMClass=nib\nMimeType={mimes};\n{owner}={exe}\n{icon_line}",
            name = branding::APP_NAME, exec = exec_line(exe), mimes = mimes().join(";"), owner = nib_web::cleanup::OWNER_KEY, exe = exe,
            icon_line = if icon { format!("{}=1\n", nib_web::cleanup::ICON_KEY) } else { String::new() })
    }

    /// A nib.desktop that exists but carries no Nib owner marker: not ours to overwrite or delete.
    fn foreign(path: &Path) -> bool { path.symlink_metadata().is_ok() && !nib_web::cleanup::owns_desktop(path) }

    fn registered_exe() -> Option<String> {
        let t = std::fs::read_to_string(nib_web::cleanup::desktop_file()?).ok()?;
        t.lines().find_map(|l| l.strip_prefix("Exec=")).map(exec_path).filter(|s| !s.is_empty())
    }
    pub fn registered() -> bool { nib_web::cleanup::desktop_file().map(|p| nib_web::cleanup::owns_desktop(&p)).unwrap_or(false) }
    fn same_path(a: &str, b: &str) -> bool { a.trim_end_matches('/') == b.trim_end_matches('/') }

    fn refresh_db() {
        if let Some(d) = nib_web::cleanup::desktop_file().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
            if have("update-desktop-database") { let _ = run("update-desktop-database", &[&d.to_string_lossy()]); }
        }
    }

    pub fn report() -> Report {
        let mut r = Report { nib: vec![], ask: vec![], chosen: vec![], runner: vec![], open_only: vec![] };
        let mut cache: Vec<(&str, String)> = vec![];
        for &(ext, mime) in MIMES {
            let cur = match cache.iter().find(|c| c.0 == mime) { Some(c) => c.1.clone(), None => { let c = current(mime); cache.push((mime, c.clone())); c } };
            if cur == DESKTOP { r.nib.push(ext); continue; }
            match take(ext, if cur.is_empty() { "" } else { "other" }) {
                Take::OpenOnly => r.open_only.push(ext),
                Take::KeepRunner => r.runner.push((ext, app_name(&cur))),
                Take::Default => r.chosen.push((ext, app_name(&cur))),
            }
        }
        r
    }

    pub fn install() -> Result<Report, String> {
        if cfg!(target_os = "macos") { return Err("Default editor is not available on macOS yet. Use Finder: Get Info > Open with > Change All.".into()); }
        let exe = sys::exe().to_string_lossy().into_owned();
        if exe.is_empty() { return Err("cannot find the path of this program".into()); }
        if exe.contains(['\n', '\r']) { return Err("the path of this program has a line break; it cannot go into a .desktop file".into()); }
        let path = nib_web::cleanup::desktop_file().ok_or("cannot find ~/.local/share/applications")?;
        if foreign(&path) {
            return Err(format!("Refused: {} already exists and was not written by {} (it has no {} line). Nothing was changed; move or delete that file, then run --associate again.",
                path.display(), branding::APP_NAME, nib_web::cleanup::OWNER_KEY));
        }
        // the icon is Nib's to write when it is not there yet, or when an earlier registration of ours wrote it
        let had_icon_mark = std::fs::read_to_string(&path).ok().and_then(|t| nib_web::cleanup::desktop_value(&t, nib_web::cleanup::ICON_KEY).map(|v| v.trim() == "1")).unwrap_or(false);
        let mut icon_ours = false;
        if let Some(ip) = nib_web::cleanup::icon_file() {
            if had_icon_mark || ip.symlink_metadata().is_err() {
                if let Some(d) = ip.parent() { let _ = std::fs::create_dir_all(d); }
                icon_ours = crate::buf::atomic_write_bytes(&ip, ICON_PNG).is_ok();
            }
        }
        if let Some(d) = path.parent() { std::fs::create_dir_all(d).map_err(|e| format!("cannot create {}: {e}", d.display()))?; }
        crate::buf::atomic_write_bytes(&path, desktop_text(&exe, icon_ours).as_bytes())?;
        refresh_db();
        if !have("xdg-mime") {
            return Err(format!("Wrote {} (Nib is in Open with), but `xdg-mime` was not found, so no file type was made the default. Install xdg-utils.", path.display()));
        }
        // earlier defaults, saved once
        let pf = prev_file();
        let mut prev: Vec<(String, String)> = std::fs::read_to_string(&pf).unwrap_or_default().lines()
            .filter_map(|l| l.split_once('=')).map(|(a, b)| (a.to_string(), b.to_string())).collect();
        let mp_before = mimeapps().map(|p| p.exists());
        for &(ext, mime) in MIMES {
            let cur = current(mime);
            if take(ext, if cur.is_empty() || cur == DESKTOP { "" } else { "other" }) != Take::Default { continue; }
            if cur != DESKTOP && !prev.iter().any(|p| p.0 == mime) { prev.push((mime.to_string(), cur)); }
            let _ = run("xdg-mime", &["default", DESKTOP, mime]);
        }
        if mp_before == Some(false) && mimeapps().map(|p| p.exists()).unwrap_or(false) && !prev.iter().any(|p| p.0 == MADE_MIMEAPPS) {
            prev.push((MADE_MIMEAPPS.to_string(), "1".to_string()));
        }
        if let Some(d) = pf.parent() { let _ = std::fs::create_dir_all(d); }
        let text: String = prev.iter().map(|(a, b)| format!("{a}={b}\n")).collect();
        crate::buf::atomic_write_bytes(&pf, text.as_bytes())?;
        Ok(report())
    }

    /// `mimeapps.list` text without `nib.desktop` in the lists of the given mime types; None when nothing changes.
    pub(super) fn strip_defaults(text: &str, mimes: &[&str]) -> Option<String> {
        let (mut out, mut changed, mut sect) = (String::new(), false, "");
        for line in text.split_inclusive('\n') {
            let t = line.trim_end_matches(['\n', '\r']);
            if t.starts_with('[') { sect = if t == "[Default Applications]" || t == "[Added Associations]" { "x" } else { "" }; }
            if sect == "x" {
                if let Some((k, v)) = t.split_once('=') {
                    if mimes.contains(&k.trim()) && v.split(';').any(|a| a == DESKTOP) {
                        changed = true;
                        let keep: Vec<&str> = v.split(';').filter(|a| !a.is_empty() && *a != DESKTOP).collect();
                        if !keep.is_empty() { out.push_str(&format!("{k}={};\n", keep.join(";"))); }
                        continue;
                    }
                }
            }
            out.push_str(line);
        }
        changed.then_some(out)
    }

    /// True when `text` is only the empty "[Default Applications]" header (blank lines aside): nothing of anybody's is in it.
    pub(super) fn only_empty_header(text: &str) -> bool {
        let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
        lines.next() == Some("[Default Applications]") && lines.next().is_none()
    }

    pub fn uninstall(force: bool) -> Result<String, String> {
        let me = sys::exe().to_string_lossy().into_owned();
        if let Some(d) = nib_web::cleanup::desktop_file() {
            if foreign(&d) {
                return Ok(format!("{} is not {}'s (it has no {} line); left it and the file type defaults alone", d.display(), branding::APP_NAME, nib_web::cleanup::OWNER_KEY));
            }
        }
        if let Some(other) = registered_exe() {
            if !force && !same_path(&other, &me) && Path::new(&other).is_file() {
                return Ok(format!("File types are registered by another copy ({other}); left them. Run `--unassociate --force` to remove anyway"));
            }
        }
        let had_file = registered();
        let pf = prev_file();
        let prev: Vec<(String, String)> = std::fs::read_to_string(&pf).unwrap_or_default().lines()
            .filter_map(|l| l.split_once('=')).map(|(a, b)| (a.to_string(), b.to_string())).collect();
        let all = mimes();
        let ours: Vec<&str> = if have("xdg-mime") { all.iter().copied().filter(|m| current(m) == DESKTOP).collect() } else { Vec::new() };
        // saved defaults first (xdg-mime), then drop whatever of ours is left in mimeapps.list
        for m in &ours {
            if let Some((_, p)) = prev.iter().find(|p| p.0 == *m && !p.1.is_empty()) { let _ = run("xdg-mime", &["default", p, m]); }
        }
        let mut any = had_file || !ours.is_empty();
        if let Some(mp) = mimeapps() {
            if let Ok(t) = std::fs::read_to_string(&mp) {
                let t = match strip_defaults(&t, &all) { Some(n) => { 
                    // a symlinked mimeapps.list (dotfiles managers): write through the link, never replace the link itself
                    let real = std::fs::canonicalize(&mp).unwrap_or_else(|_| mp.clone());
                    crate::buf::atomic_write_bytes(&real, n.as_bytes())?; any = true; n } None => t };
                // a mimeapps.list that Nib's first `xdg-mime default` created and that is now empty goes away; any other content stays
                if prev.iter().any(|p| p.0 == MADE_MIMEAPPS) && only_empty_header(&t) { nib_web::cleanup::remove_path(&mp)?; }
            }
        }
        // the launcher only when it is ours (checked above); the icon only when Nib wrote it
        if let Some(d) = nib_web::cleanup::desktop_file() {
            let icon_ours = std::fs::read_to_string(&d).ok().and_then(|t| nib_web::cleanup::desktop_value(&t, nib_web::cleanup::ICON_KEY).map(|v| v.trim() == "1")).unwrap_or(false);
            nib_web::cleanup::remove_path(&d)?;
            if icon_ours { if let Some(i) = nib_web::cleanup::icon_file() { nib_web::cleanup::remove_path(&i)?; } }
        }
        nib_web::cleanup::remove_path(&pf)?;
        refresh_db();
        // "any" is false when nothing of ours was found (no launcher, no defaults, no mimeapps lines): say so
        Ok(if any { format!("Removed {}'s file type registration; earlier defaults are back", branding::APP_NAME) } else { "File types were not registered".into() })
    }

    pub fn summary() -> String {
        if cfg!(target_os = "macos") { return "not available on macOS".into(); }
        if !registered() { return "not registered".into(); }
        let r = report();
        let who = match registered_exe() {
            Some(e) if same_path(&e, &sys::exe().to_string_lossy()) => "this copy".to_string(),
            Some(e) if !Path::new(&e).is_file() => format!("a moved or deleted copy ({e}); --unassociate removes it"),
            Some(e) => format!("another copy ({e})"),
            None => "partial".into(),
        };
        format!("registered ({who}): {} types open in {}, {} kept by another app", r.nib.len(), branding::APP_NAME, r.chosen.len() + r.runner.len())
    }

    /// No settings page to open here: the dialog has no such button on Linux (`Report::blocked` is false).
    pub fn open_settings() -> bool { false }

    /// Hidden on macOS (and when nothing can be written): the menu entry only shows where this works.
    pub fn supported() -> bool { cfg!(target_os = "linux") }

    impl Report {
        pub fn text(&self) -> String {
            let dots = |v: &[&str], max: usize| {
                let mut s = v.iter().take(max).map(|e| format!(".{e}")).collect::<Vec<_>>().join(" ");
                if v.len() > max { s += &format!(" and {} more", v.len() - max); }
                s
            };
            let grouped = |v: &[(&str, String)]| {
                let mut g: Vec<(String, Vec<&str>)> = vec![];
                for (e, app) in v { match g.iter_mut().find(|x| &x.0 == app) { Some(x) => x.1.push(e), None => g.push((app.clone(), vec![e])) } }
                g.iter().map(|(a, es)| format!("  {a}: {}", dots(es, 12))).collect::<Vec<_>>().join("\n")
            };
            let mut t = format!("{} is the default app for {} file types: {}.", branding::APP_NAME, self.nib.len(), dots(&self.nib, 18));
            if !self.chosen.is_empty() { t += &format!("\n\nStill with another app (run --associate again, or pick {} in your file manager's Open with):\n{}", branding::APP_NAME, grouped(&self.chosen)); }
            if !self.runner.is_empty() { t += &format!("\n\nScripts stay with the app that runs or opens them now ({} is in Open with):\n{}", branding::APP_NAME, grouped(&self.runner)); }
            if !self.open_only.is_empty() { t += &format!("\n\nIn Open with only: {}.", dots(&self.open_only, 18)); }
            t + &format!("\n\nEach file opens in a new {} window. Written: ~/.local/share/applications/{DESKTOP} and your defaults in ~/.config/mimeapps.list; --unassociate puts the old ones back.", branding::APP_NAME)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn exec_roundtrip() {
            for p in ["/usr/bin/nib", "/opt/my apps/nib", "/home/a/$x/`y`/\"q\"/100%/b\\s/nib"] {
                assert_eq!(exec_path(&exec_line(p)), p, "{p}");
            }
        }
        #[test]
        fn strip_keeps_foreign_lines() {
            let t = "[Default Applications]\ntext/plain=nib.desktop;\ntext/markdown=nib.desktop;org.a.desktop;\nimage/png=nib.desktop;\n[Other]\ntext/plain=nib.desktop;\n";
            let o = strip_defaults(t, &["text/plain", "text/markdown"]).unwrap();
            assert_eq!(o, "[Default Applications]\ntext/markdown=org.a.desktop;\nimage/png=nib.desktop;\n[Other]\ntext/plain=nib.desktop;\n");
            assert!(strip_defaults("[Default Applications]\ntext/plain=a.desktop;\n", &["text/plain"]).is_none());
        }
        #[test]
        fn only_header_means_empty() {
            assert!(only_empty_header("[Default Applications]
"));
            assert!(only_empty_header("
[Default Applications]

"));
            assert!(!only_empty_header("[Default Applications]
text/plain=a.desktop;
"));
            assert!(!only_empty_header("[Default Applications]
[Added Associations]
"));
            assert!(!only_empty_header(""));
        }
        #[test]
        fn mime_table_is_clean() {
            for &(e, m) in MIMES { assert!(TYPES.iter().any(|t| t.0 == e), ".{e} not in TYPES"); assert!(m.contains('/')); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn table_is_clean() {
        let mut seen = std::collections::HashSet::new();
        for &(e, n) in TYPES {
            assert!(seen.insert(e), "duplicate .{e}");
            assert!(!e.is_empty() && e.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()), "bad ext {e}");
            assert!(!n.is_empty());
        }
        for e in OPEN_ONLY.iter().chain(RUNNABLE) { assert!(seen.contains(e), ".{e} not in TYPES"); }
    }
    #[test]
    fn take_rules() {
        assert_eq!(take("md", ""), Take::Default);
        assert_eq!(take("md", "VSCode.md"), Take::Default);
        assert_eq!(take("html", ""), Take::OpenOnly);
        assert_eq!(take("bat", "batfile"), Take::OpenOnly);
        assert_eq!(take("csv", "Excel.CSV"), Take::OpenOnly);
        assert_eq!(take("py", "Python.File"), Take::KeepRunner);
        assert_eq!(take("js", "JSFile"), Take::KeepRunner);
        assert_eq!(take("py", ""), Take::Default);
        assert_eq!(take("sh", "Nib.sh"), Take::Default);
    }
    #[test]
    fn ours_and_cmd() {
        assert!(is_ours("Nib.md") && is_ours("nib.rs") && !is_ours("Nib") && !is_ours("Nibble.md") && !is_ours("VSCode.md"));
        assert_eq!(cmd_exe(r#""C:\a b\nib.exe" "%1""#), r"C:\a b\nib.exe");
        assert_eq!(cmd_exe(r"C:\x\nib.exe %1"), r"C:\x\nib.exe");
        assert_eq!(open_cmd(r"C:\a\nib.exe"), r#""C:\a\nib.exe" "%1""#);
    }
}
