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
use crate::{branding, sys};
use std::path::Path;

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

// ---------------- install / remove ----------------
pub struct Report {
    pub nib: Vec<&'static str>, pub ask: Vec<&'static str>, pub chosen: Vec<(&'static str, String)>,
    pub runner: Vec<(&'static str, String)>, pub open_only: Vec<&'static str>,
}

impl Report {
    /// Some types still need the user's OK in Windows (Settings or the one-time "Select an app" box).
    pub fn blocked(&self) -> bool { !self.chosen.is_empty() || !self.ask.is_empty() }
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
