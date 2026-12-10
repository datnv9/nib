//! Data location rules, tiny settings file, Explorer context menu (HKCU only) and purge.
use crate::branding;
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::{os::windows::process::CommandExt, process::Command};

#[cfg(windows)]
const NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const BASE: &str = r"HKCU\Software\Classes";
/// (class key, label, argument placeholder)
#[cfg(windows)]
const ENTRIES: [(&str, &str, &str); 3] = [
    ("*", branding::LABEL_FILE, "%1"),
    ("Directory", branding::LABEL_DIR, "%1"),
    (r"Directory\Background", branding::LABEL_DIR, "%V"),
];

/// %SystemRoot%\System32 (never a relative or CWD lookup).
#[cfg(windows)]
pub fn sys32() -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").or_else(|| std::env::var_os("windir")).unwrap_or_else(|| r"C:\Windows".into())).join("System32")
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let n = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()).to_string_lossy().trim_end_matches(['\\', '/']).to_string();
    // Windows paths are case-insensitive; on Unix an exact compare is the right one.
    if cfg!(windows) { n(a).to_lowercase() == n(b).to_lowercase() } else { n(a) == n(b) }
}

/// Resolve `name` through PATH ourselves: absolute directories only, never the current directory or the exe directory.
pub fn find_exe(name: &str) -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok();
    let me = exe_dir();
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|d| d.is_absolute())
        .filter(|d| cwd.as_deref().map(|c| !same_dir(d, c)).unwrap_or(true) && !(cfg!(windows) && same_dir(d, &me)))
        .map(|d| d.join(name)).find(|p| p.is_file())
}

/// Absolute path of git.exe: PATH (minus CWD / exe dir), the usual install folders, then the portable Git Nib
/// downloaded (`nib_web::gitbin`, shared with the web view).
pub fn git_path() -> PathBuf { nib_web::gitbin::path() }

pub fn exe() -> PathBuf { std::env::current_exe().unwrap_or_default() }
fn exe_dir() -> PathBuf { exe().parent().map(Path::to_path_buf).unwrap_or_default() }

pub fn portable() -> bool { ["nib.portable", "portable.flag"].iter().any(|f| exe_dir().join(f).is_file()) }

/// Where data lives. Never created here.
pub fn data_dir() -> PathBuf {
    if portable() { return exe_dir().join(branding::DATA_DIR); }
    #[cfg(not(windows))]
    { nib_web::sys::unix_config_dir().unwrap_or_else(|| exe_dir().join(branding::DATA_DIR)) }
    #[cfg(windows)]
    match std::env::var_os("APPDATA") { Some(a) => PathBuf::from(a).join(branding::APP_NAME), None => exe_dir().join(branding::DATA_DIR) }
}

// ---------------- settings ----------------
#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    pub dark: Option<bool>, pub w: f32, pub h: f32, pub sidebar: f32, pub cols: u8, pub blame_inline: bool, pub blame_gutter: bool,
    pub search_include: String, pub search_exclude: String, pub search_use_ignore: bool,
    /// Folder search runs while typing (debounced) when true, on Enter when false.
    pub search_live: bool,
    /// Diff tabs show the whole file (true) or only the changes with expandable gaps.
    pub diff_full: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            dark: None, w: 1200.0, h: 760.0, sidebar: 300.0, cols: 0, blame_inline: true, blame_gutter: false,
            search_include: String::new(), search_exclude: crate::search::DEFAULT_EXCLUDE.to_string(), search_use_ignore: true, search_live: true, diff_full: false,
        }
    }
}

/// Single-line, control-free, at most 512 chars (keeps the ini free of injected keys).
fn clean_line(v: &str) -> String { v.chars().filter(|c| !c.is_control()).take(512).collect::<String>().trim().to_string() }

impl Settings {
    pub fn load() -> Self {
        match std::fs::read(data_dir().join("settings.ini")) { Ok(b) => Self::parse(&String::from_utf8_lossy(&b)), Err(_) => Self::default() }
    }

    /// Tolerant parser: BOM stripped, non-finite numbers ignored, sizes clamped.
    pub fn parse(t: &str) -> Self {
        let mut s = Self::default();
        let t = t.strip_prefix('\u{feff}').unwrap_or(t);
        let num = |v: &str, lo: f32, hi: f32| v.parse::<f32>().ok().filter(|x| x.is_finite()).map(|x| x.clamp(lo, hi));
        for l in t.lines() {
            let Some((k, v)) = l.split_once('=') else { continue };
            let v = v.trim();
            match k.trim() {
                "theme" => s.dark = match v { "dark" => Some(true), "light" => Some(false), _ => None },
                "width" => if let Some(x) = num(v, 480.0, 8000.0) { s.w = x },
                "height" => if let Some(x) = num(v, 320.0, 8000.0) { s.h = x },
                "sidebar" => if let Some(x) = num(v, 180.0, 4000.0) { s.sidebar = x },
                "blame_inline" => s.blame_inline = v == "1",
                "blame_gutter" => s.blame_gutter = v == "1",
                "search_include" => s.search_include = clean_line(v),
                "search_exclude" => s.search_exclude = clean_line(v),
                "search_use_ignore" => s.search_use_ignore = v != "0",
                "search_live" => s.search_live = v != "0",
                "diff_full" => s.diff_full = v == "1",
                "columns" => s.cols = v.split(',').fold(0u8, |a, n| a | match n.trim() { "size" => 1, "modified" => 2, "created" => 4, "type" => 8, _ => 0 }),
                _ => {}
            }
        }
        s
    }

    pub fn render(&self) -> String {
        let theme = match self.dark { Some(true) => "dark", Some(false) => "light", None => "" };
        let mut t = String::new();
        if !theme.is_empty() { t += &format!("theme={theme}\n"); }
        t += &format!("width={:.0}\nheight={:.0}\nsidebar={:.0}\n", self.w, self.h, self.sidebar);
        let names: Vec<&str> = [(1u8, "size"), (2, "modified"), (4, "created"), (8, "type")].iter().filter(|(b, _)| self.cols & b != 0).map(|x| x.1).collect();
        t += &format!("columns={}\n", names.join(","));
        t += &format!("blame_inline={}\nblame_gutter={}\n", self.blame_inline as u8, self.blame_gutter as u8);
        t += &format!("search_include={}\nsearch_exclude={}\nsearch_use_ignore={}\n", clean_line(&self.search_include), clean_line(&self.search_exclude), self.search_use_ignore as u8);
        t += &format!("search_live={}\n", self.search_live as u8);
        t += &format!("diff_full={}\n", self.diff_full as u8);
        t
    }

    /// Writes the single file atomically (temp + rename), creating the data dir only now.
    pub fn save(&self) -> std::io::Result<()> {
        let d = data_dir();
        std::fs::create_dir_all(&d)?;
        crate::buf::atomic_write_bytes(&d.join("settings.ini"), self.render().as_bytes()).map_err(std::io::Error::other)
    }
}

#[cfg(test)]
mod settings_tests {
    use super::*;
    #[test]
    fn nan_inf_ignored() {
        let s = Settings::parse("width=nan\nheight=inf\nsidebar=-inf\n");
        let d = Settings::default();
        assert_eq!((s.w, s.h, s.sidebar), (d.w, d.h, d.sidebar));
    }
    #[test]
    fn bom_first_key_and_clamp() {
        let s = Settings::parse("\u{feff}width=99999\nsidebar=1\ntheme=light\n");
        assert_eq!(s.w, 8000.0); assert_eq!(s.sidebar, 180.0); assert_eq!(s.dark, Some(false));
    }
    #[test]
    fn garbage_is_default() {
        assert_eq!(Settings::parse("\u{0}\u{1}=== \n=\nwidth\nfoo=bar\n\u{fffd}\u{fffd}"), Settings::default());
    }
    #[test]
    fn render_roundtrip() {
        let mut s = Settings::default(); s.cols = 5; s.dark = Some(true); s.blame_gutter = true; s.w = 1000.0;
        assert_eq!(Settings::parse(&s.render()), s);
    }
    #[test]
    fn default_columns_name_only() {
        assert_eq!(Settings::default().cols, 0);
        assert_eq!(Settings::parse("").cols, 0);
        assert_eq!(Settings::parse("columns=
").cols, 0);
        // an existing ini with explicit columns keeps working
        assert_eq!(Settings::parse("columns=size,modified
").cols, 3);
        assert_eq!(Settings::parse("columns=type
").cols, 8);
        let mut s = Settings::default(); s.cols = 0;
        assert_eq!(Settings::parse(&s.render()).cols, 0);
    }
    #[test]
    fn search_defaults() {
        let d = Settings::default();
        assert_eq!(d.search_include, ""); assert_eq!(d.search_exclude, crate::search::DEFAULT_EXCLUDE); assert!(d.search_use_ignore); assert!(d.search_live);
        assert_eq!(Settings::parse(""), d);
    }
    #[test]
    fn search_roundtrip_and_injection() {
        let mut s = Settings::default();
        s.search_include = "*.rs, src/**".into(); s.search_exclude = "a\nwidth=5\r\nsidebar=1\u{0}".into(); s.search_use_ignore = false; s.search_live = false;
        let p = Settings::parse(&s.render());
        assert_eq!(p.search_include, "*.rs, src/**");
        assert_eq!(p.search_exclude, "awidth=5sidebar=1");
        assert!(!p.search_use_ignore); assert!(!p.search_live);
        assert_eq!((p.w, p.sidebar), (1200.0, 300.0));
        s.search_include = "x".repeat(2000);
        assert_eq!(Settings::parse(&s.render()).search_include.len(), 512);
    }
    #[test]
    fn atomic_save_replaces_without_tmp() {
        let d = std::env::temp_dir().join(format!("nib-set-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d); std::fs::create_dir_all(&d).unwrap();
        let p = d.join("settings.ini");
        std::fs::write(&p, "width=1").unwrap();
        crate::buf::atomic_write_bytes(&p, Settings::default().render().as_bytes()).unwrap();
        assert!(std::fs::read_to_string(&p).unwrap().contains("sidebar=300"));
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }
}

// ---------------- registry (reg.exe, no deps) ----------------
// Everything from here to `mod unix` is the Windows-only part (registry, Explorer menu package, PATH in HKCU).
#[cfg(windows)]
pub use win::*;
#[cfg(not(windows))]
pub use unix::*;

#[cfg(windows)]
mod win {
use super::*;
fn reg(args: &[&str]) -> bool {
    Command::new(sys32().join("reg.exe")).args(args).creation_flags(NO_WINDOW)
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null())
        .status().map(|s| s.success()).unwrap_or(false)
}

/// Default value of `<key>\command`, if the key exists.
fn reg_command(k: &str) -> Option<String> {
    let o = Command::new(sys32().join("reg.exe")).args(["query", &format!(r"{k}\command"), "/ve"]).creation_flags(NO_WINDOW)
        .stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

fn key(class: &str) -> String { format!(r"{BASE}\{class}\shell\{}", branding::APP_NAME) }

/// `reg query` output of a classic key whose command starts with a quoted path to a nib.exe that is gone.
fn stale_nib_cmd(out: &str) -> bool {
    let Some(v) = out.lines().find(|l| l.contains("REG_SZ")).and_then(|l| l.split("REG_SZ").nth(1)) else { return false };
    let v = v.trim();
    let Some(rest) = v.strip_prefix('"') else { return false };
    let Some(p) = rest.split('"').next() else { return false };
    let p = Path::new(p);
    p.file_name().map(|n| n.to_string_lossy().eq_ignore_ascii_case(branding::EXE_NAME)).unwrap_or(false) && !p.is_file()
}

fn install_classic() -> Result<String, String> {
    let exe = exe().to_string_lossy().into_owned();
    for (class, label, arg) in ENTRIES {
        let k = key(class);
        let cmd = format!("\"{exe}\" \"{arg}\"");
        let ok = reg(&["add", &k, "/ve", "/d", label, "/f"])
            && reg(&["add", &k, "/v", "Icon", "/d", &exe, "/f"])
            && reg(&["add", &format!(r"{k}\command"), "/ve", "/d", &cmd, "/f"]);
        if !ok { let _ = uninstall_classic(); return Err(format!("Could not write {k}")); }
    }
    Ok(format!("Installed right-click menu for {exe}"))
}

fn uninstall_classic() -> Result<String, String> {
    let exe = exe().to_string_lossy().into_owned();
    let (mut removed, mut foreign) = (0, 0);
    for (class, _, _) in ENTRIES {
        let k = key(class);
        let Some(cmd) = reg_command(&k) else { continue };
        // Only delete keys whose command points at this exe, or at a nib.exe that no longer exists (moved/deleted copy).
        if !cmd.to_lowercase().contains(&exe.to_lowercase()) && !stale_nib_cmd(&cmd) { foreign += 1; continue; }
        if reg(&["delete", &k, "/f"]) { removed += 1; } else { return Err(format!("Could not delete {k}")); }
    }
    Ok(if removed == 0 && foreign == 0 { "Right-click menu was not installed".into() }
       else if foreign > 0 { format!("Removed {removed} key(s); left {foreign} that point at a different program") }
       else { format!("Removed {removed} right-click menu key(s)") })
}

/// (installed keys count, all point at the current exe)
pub fn classic_state() -> (usize, bool) {
    let exe = exe().to_string_lossy().into_owned();
    let mut n = 0;
    let mut cur = true;
    for (class, _, _) in ENTRIES {
        let k = key(class);
        if let Some(c) = reg_command(&k) { n += 1; if !c.to_lowercase().contains(&exe.to_lowercase()) { cur = false; } }
    }
    (n, cur)
}

// ---------------- Windows 11 top-level menu (sparse package + IExplorerCommand dll) ----------------
// Files written (only when Developer Mode is on, next to the exe): <exe dir>\nib-shell\{AppxManifest.xml, logo.png, nib_shell.dll, nib-menu.exe}
// plus the OS-created <exe dir>\nib-shell\microsoft.system.package.metadata. All removed again by uninstall / purge.
const SHELL_DLL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/nib_shell.dll"));
const STUB: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/nib_menu.exe"));
const MANIFEST: &str = include_str!("../pkg/AppxManifest.xml");
const LOGO: &[u8] = include_bytes!("../../../assets/icon/app-44.png");
const PKG_REPO: &str = r"HKCU\Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages";

fn pkg_dir() -> PathBuf { exe_dir().join(branding::PKG_DIR) }

#[repr(C)]
struct OsVersion { size: u32, major: u32, minor: u32, build: u32, platform: u32, csd: [u16; 128] }
#[link(name = "ntdll")]
extern "system" { fn RtlGetVersion(v: *mut OsVersion) -> i32; }

/// Windows build number (22000+ = Windows 11).
pub fn win_build() -> u32 {
    let mut v = OsVersion { size: std::mem::size_of::<OsVersion>() as u32, major: 0, minor: 0, build: 0, platform: 0, csd: [0; 128] };
    unsafe { RtlGetVersion(&mut v); }
    v.build
}

/// Test hook: NIB_FORCE_CLASSIC=1 behaves as if Developer Mode were off (testhooks builds only).
fn force_classic() -> bool { cfg!(feature = "testhooks") && std::env::var_os("NIB_FORCE_CLASSIC").map(|v| v == "1").unwrap_or(false) }

/// Developer Mode (read-only registry check).
fn dev_mode() -> bool {
    if force_classic() { return false; }
    let o = Command::new(sys32().join("reg.exe")).args(["query", r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock", "/v", "AllowDevelopmentWithoutDevLicense"])
        .creation_flags(NO_WINDOW).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output();
    o.map(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).lines().any(|l| l.contains("AllowDevelopmentWithoutDevLicense") && l.trim_end().ends_with("0x1"))).unwrap_or(false)
}

extern "system" { fn MultiByteToWideChar(cp: u32, flags: u32, src: *const u8, n: i32, dst: *mut u16, m: i32) -> i32; }

/// Decode console output of reg.exe (OEM code page, so non-ASCII paths survive).
fn decode_oem(b: &[u8]) -> String {
    if b.is_empty() { return String::new(); }
    unsafe {
        let n = MultiByteToWideChar(1, 0, b.as_ptr(), b.len() as i32, std::ptr::null_mut(), 0);
        if n <= 0 { return String::from_utf8_lossy(b).into_owned(); }
        let mut w = vec![0u16; n as usize];
        MultiByteToWideChar(1, 0, b.as_ptr(), b.len() as i32, w.as_mut_ptr(), n);
        String::from_utf16_lossy(&w)
    }
}

/// Package registered for this user? Some(install folder) when our package name is present (read-only registry query).
fn pkg_registered() -> Option<String> {
    let o = Command::new(sys32().join("reg.exe")).args(["query", PKG_REPO])
        .creation_flags(NO_WINDOW).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output().ok()?;
    let t = decode_oem(&o.stdout);
    let k = t.lines().find(|l| l.contains(&format!(r"\{}_", branding::PKG_NAME)))?.trim().to_string();
    let r = Command::new(sys32().join("reg.exe")).args(["query", &k, "/v", "PackageRootFolder"]).creation_flags(NO_WINDOW)
        .stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output().ok()?;
    let rt = decode_oem(&r.stdout);
    let root = rt.lines().find(|l| l.contains("PackageRootFolder")).and_then(|l| l.split("REG_SZ").nth(1)).map(|s| s.trim().to_string()).unwrap_or_default();
    Some(root)
}

/// Run a PowerShell script (absolute powershell.exe, no window, 90 s limit). Returns (exit code, stdout as UTF-8).
/// Extra environment variables carry data (never interpolated into the command text).
fn ps_out(script: &str, extra: &[(&str, String)]) -> Option<(i32, String)> {
    use std::io::Read;
    let script = format!("[Console]::OutputEncoding=[Text.Encoding]::UTF8\n{script}");
    let mut cmd = Command::new(sys32().join(r"WindowsPowerShell\v1.0\powershell.exe"));
    cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden", "-Command", &script])
        .env("NIB_PKG_DIR", pkg_dir()).env("NIB_EXE_DIR", exe_dir()).env("NIB_PKG_NAME", branding::PKG_NAME);
    for (k, v) in extra { cmd.env(k, v); }
    let mut c = cmd.creation_flags(NO_WINDOW).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null())
        .spawn().ok()?;
    let mut so = c.stdout.take()?;
    let reader = std::thread::spawn(move || { let mut v = vec![]; let _ = so.by_ref().take(1 << 20).read_to_end(&mut v); v });
    let end = std::time::Instant::now() + std::time::Duration::from_secs(90);
    loop {
        match c.try_wait() {
            Ok(Some(s)) => return Some((s.code()?, String::from_utf8_lossy(&reader.join().unwrap_or_default()).into_owned())),
            Ok(None) if std::time::Instant::now() < end => std::thread::sleep(std::time::Duration::from_millis(50)),
            _ => { let _ = c.kill(); let _ = c.wait(); return None; }
        }
    }
}

fn ps(script: &str, extra: &[(&str, String)]) -> Option<i32> { ps_out(script, extra).map(|r| r.0) }

/// Lists our packages as `FullName|InstallLocation` lines.
const PS_LIST: &str = r#"$ErrorActionPreference='Stop'
try { Get-AppxPackage -Name $env:NIB_PKG_NAME | ForEach-Object { $_.PackageFullName + '|' + $_.InstallLocation }; exit 0 } catch { exit 2 }"#;

/// Removes the packages named in NIB_REMOVE (full names, '|' separated) and stops the dllhost surrogates holding a dll
/// below one of the folders in NIB_DIRS ('|' separated). Exit 0 ok, 2 failure.
const PS_REMOVE: &str = r#"$ErrorActionPreference='Stop'
try {
  foreach($n in ($env:NIB_REMOVE -split '\|')){ if($n){ Remove-AppxPackage -Package $n } }
  $dirs=@($env:NIB_DIRS -split '\|' | Where-Object { $_ })
  Get-Process dllhost -ErrorAction SilentlyContinue | Where-Object { $p=$_; try { @($p.Modules | Where-Object { $m=$_.FileName; @($dirs | Where-Object { $m.StartsWith($_+'\',[StringComparison]::OrdinalIgnoreCase) }).Count -gt 0 }).Count -gt 0 } catch { $false } } | Stop-Process -Force -ErrorAction SilentlyContinue
  exit 0
} catch { exit 2 }"#;

/// -Register has no -LiteralPath, so [ ] * ? in the manifest path are wildcard-escaped; -ExternalLocation is literal (escaping it
/// would register a folder named with backticks).
const PS_REGISTER: &str = r#"$ErrorActionPreference='Stop'
try {
  $d=$env:NIB_PKG_DIR
  $m=[WildcardPattern]::Escape([IO.Path]::Combine($d,'AppxManifest.xml'))
  Add-AppxPackage -Register $m -ExternalLocation $d
  exit 0
} catch { exit 2 }"#;

#[derive(Debug, PartialEq)]
enum Owner { Ours, Stale, Other }

struct Pkg { full: String, loc: String, owner: Owner }

/// Classify a registered package: ours (same folder, compared canonically: subst, mapped drive, 8.3, case), stale
/// (install folder or its nib.exe is gone: the copy was moved or deleted) or another live copy.
fn classify(loc: &str) -> Owner {
    let l = Path::new(loc);
    if l.exists() && pkg_dir().exists() && same_dir(l, &pkg_dir()) { return Owner::Ours; }
    if !l.is_dir() || !l.parent().map(|p| p.join(branding::EXE_NAME).is_file()).unwrap_or(false) { return Owner::Stale; }
    Owner::Other
}

fn list_pkgs() -> Result<Vec<Pkg>, String> {
    let (c, out) = ps_out(PS_LIST, &[]).ok_or("could not query the Windows 11 menu package")?;
    if c != 0 { return Err("could not query the Windows 11 menu package".into()); }
    Ok(out.lines().filter_map(|l| l.trim().split_once('|')).map(|(f, p)| Pkg { full: f.to_string(), loc: p.to_string(), owner: classify(p) }).collect())
}

/// Remove the listed packages (and stop the surrogates holding their dlls). Err = Windows failed.
fn remove_pkgs(p: &[&Pkg]) -> Result<(), String> {
    let mut dirs: Vec<String> = vec![pkg_dir().to_string_lossy().into_owned()];
    dirs.extend(p.iter().map(|x| x.loc.clone()).filter(|l| !l.is_empty()));
    let names = p.iter().map(|x| x.full.clone()).collect::<Vec<_>>().join("|");
    match ps(PS_REMOVE, &[("NIB_REMOVE", names), ("NIB_DIRS", dirs.join("|"))]) {
        Some(0) => Ok(()),
        Some(c) => Err(format!("Windows could not remove the previous package (code {c})")),
        None => Err("removing the previous package timed out".into()),
    }
}

fn manifest() -> String {
    let b = branding::APP_NAME;
    MANIFEST.replace("{PKG}", branding::PKG_NAME).replace("{APP}", b).replace("{EXE}", branding::STUB_NAME).replace("{DLL}", branding::DLL_NAME)
        .replace("{CLSID_FILE}", &branding::guid_str(branding::CLSID_FILE)).replace("{CLSID_DIR}", &branding::guid_str(branding::CLSID_DIR))
}

/// Delete the files we wrote (retrying while the surrogate lets go of the dll), then the folder if empty.
fn is_reparse(p: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    std::fs::symlink_metadata(p).map(|m| m.file_attributes() & 0x400 != 0).unwrap_or(false)
}

fn remove_pkg_files() -> Result<(), String> {
    let d = pkg_dir();
    if !d.exists() && !is_reparse(&d) { return Ok(()); }
    if is_reparse(&d) { return Err(format!("{} is a junction or symlink; not touching it", d.display())); }
    let _ = std::fs::remove_dir_all(d.join("microsoft.system.package.metadata"));
    for f in ["AppxManifest.xml", "logo.png", branding::DLL_NAME, branding::STUB_NAME] {
        let p = d.join(f);
        for i in 0..30 {
            match std::fs::remove_file(&p) {
                Ok(_) => break,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Err(e) if i == 29 => return Err(format!("Could not delete {}: {e}", p.display())),
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(100)),
            }
        }
    }
    // Only if empty: never delete anything we did not write.
    let _ = std::fs::remove_dir(&d);
    Ok(())
}

fn write_pkg_files() -> std::io::Result<()> {
    let d = pkg_dir();
    let bad = |p: &Path| std::io::Error::other(format!("{} is a junction or symlink; refusing to write through it", p.display()));
    if is_reparse(&d) { return Err(bad(&d)); }
    std::fs::create_dir_all(&d)?;
    for f in ["logo.png", branding::DLL_NAME, branding::STUB_NAME, "AppxManifest.xml"] { if is_reparse(&d.join(f)) { return Err(bad(&d.join(f))); } }
    std::fs::write(d.join("logo.png"), LOGO)?;
    std::fs::write(d.join(branding::DLL_NAME), SHELL_DLL)?;
    std::fs::write(d.join(branding::STUB_NAME), STUB)?;
    std::fs::write(d.join("AppxManifest.xml"), manifest())
}

/// Try to install the Windows 11 top-level entry. Ok(note) (note = a replaced registration of another copy, to tell the user);
/// Err = reason (caller falls back to the classic keys).
fn install_package() -> Result<Option<String>, String> {
    if !dev_mode() {
        return Err("Developer Mode is off: turn it on in Settings > System > For developers to get the entry in the main menu".into());
    }
    // Drop any older registration / surrogate first so the dll can be rewritten. A failure is reported, never ignored.
    let mut note = None;
    let old = list_pkgs()?;
    if !old.is_empty() || pkg_dir().exists() {
        let other: Vec<String> = old.iter().filter(|p| p.owner == Owner::Other).map(|p| p.loc.clone()).collect();
        if !other.is_empty() { note = Some(format!("Replaced the registration of another {} copy ({})", branding::APP_NAME, other.join(", "))); }
        remove_pkgs(&old.iter().collect::<Vec<_>>())?;
    }
    let r = write_pkg_files().map_err(|e| format!("could not write {}: {e}", pkg_dir().display())).and_then(|_| match ps(PS_REGISTER, &[]) {
        Some(0) if list_pkgs().map(|l| l.iter().any(|p| p.owner == Owner::Ours)).unwrap_or(false) => Ok(()),
        Some(0) => Err("Windows registered the package at an unexpected folder".into()),
        Some(c) => Err(format!("Windows refused the package (code {c})")),
        None => Err("registration timed out".into()),
    });
    if r.is_err() { if let Ok(l) = list_pkgs() { let mine: Vec<&Pkg> = l.iter().filter(|p| p.owner == Owner::Ours).collect(); if !mine.is_empty() { let _ = remove_pkgs(&mine); } } let _ = remove_pkg_files(); }
    r.map(|_| note)
}

pub fn install_menu() -> Result<String, String> {
    if win_build() < 22000 { return install_classic().map(|m| format!("{m} (classic menu, Windows 10)")); }
    match install_package() {
        Ok(note) => {
            // Package registered: drop our classic keys so the entry does not appear twice.
            let _ = uninstall_classic();
            Ok(format!("Installed in the Windows 11 main right-click menu (top level).\nFiles written: {}{}", pkg_dir().display(), note.map(|n| format!("\n{n}")).unwrap_or_default()))
        }
        Err(why) => {
            let m = install_classic()?;
            Ok(format!("{m}\nInstalled in the classic menu (Windows 11: under \"Show more options\").\nTo get the entry in the main menu: {}. Then install again.",
                if why.starts_with("Developer Mode") { "turn on Developer Mode in Settings > System > For developers".to_string() } else { format!("{why}; check Developer Mode in Settings > System > For developers") }))
        }
    }
}

pub fn uninstall_menu() -> Result<String, String> { uninstall_menu_opt(false) }

/// `force` = also remove a package registered by another live copy of the exe ("remove anyway").
pub fn uninstall_menu_opt(force: bool) -> Result<String, String> {
    let mut parts: Vec<String> = vec![];
    let pk = list_pkgs()?;
    let take: Vec<&Pkg> = pk.iter().filter(|p| force || p.owner != Owner::Other).collect();
    let left: Vec<&Pkg> = pk.iter().filter(|p| !force && p.owner == Owner::Other).collect();
    if !take.is_empty() {
        remove_pkgs(&take).map_err(|e| format!("Could not remove the Windows 11 menu package: {e}"))?;
        let stale = take.iter().filter(|p| p.owner == Owner::Stale).count();
        parts.push(if stale > 0 { format!("Removed the Windows 11 menu package ({stale} stale, from a moved or deleted copy)") } else { "Removed the Windows 11 menu package".into() });
    }
    for p in &left {
        parts.push(format!("The Windows 11 menu package belongs to another copy ({}); left it. Run `--uninstall-menu --force` to remove it anyway", p.loc));
    }
    if take.is_empty() && pkg_dir().exists() {
        // No registration points at our folder any more: only leftovers of ours.
        let _ = remove_pkgs(&[]);
    }
    if pkg_dir().exists() || is_reparse(&pkg_dir()) {
        remove_pkg_files()?;
        if take.is_empty() { parts.push(format!("Deleted leftover {}", pkg_dir().display())); }
    }
    let c = uninstall_classic()?;
    if parts.is_empty() || !c.contains("not installed") { parts.push(c); }
    Ok(parts.join("\n"))
}

/// reg.exe prints in the OEM code page, so compare with every non-ASCII char folded to '?'.
fn same_lossy(a: &str, b: &Path) -> bool {
    let n = |t: &str| t.chars().map(|c| if c.is_ascii() { c.to_ascii_lowercase() } else { '?' }).collect::<String>().trim_end_matches('\\').to_string();
    n(a) == n(&b.to_string_lossy())
}

/// Human readable state of both mechanisms (for --status and the dialogs).
pub fn menu_status_text() -> String {
    format!("{}
{}: {}", menu_summary(), if portable() { "Portable data" } else { "Data" }, data_dir().display())
}

pub fn menu_summary() -> String {
    let (n, cur) = classic_state();
    let pkg = pkg_registered();
    let classic = match (n, cur) { (0, _) => "not installed".to_string(), (3, true) => "installed (3/3, this exe)".into(), (n, true) => format!("partial ({n}/3)"), (n, false) => format!("installed ({n}/3) but points at another exe") };
    let top = match &pkg {
        None => "not registered".to_string(),
        Some(r) if r.is_empty() || same_lossy(r, &exe_dir()) || same_lossy(r, &pkg_dir()) || classify(r) == Owner::Ours => "registered (this copy)".into(),
        Some(r) if !Path::new(r).is_dir() && !r.contains('?') => format!("registered by a moved or deleted copy ({r}); --uninstall-menu removes it"),
        Some(r) => format!("registered by another copy ({r})"),
    };
    let mode = match (pkg.is_some(), n > 0) {
        (true, false) => "Windows 11 main menu (top level)",
        (false, true) => "classic menu (Windows 11: Show more options)",
        (true, true) => "both (entry may appear twice; run install again)",
        (false, false) => "not installed",
    };
    let wb = win_build();
    format!("Right-click menu: {mode}\nWindows 11 package: {top}\nClassic keys: {classic}\nWindows build {wb}, Developer Mode {}\nPATH: {}\nDefault editor: {}", if dev_mode() { "on" } else { "off" }, path_status(), crate::assoc::summary())
}

/// Remove the menu, the PATH entry and every file Nib created or downloaded (data folders, state files, logs, the
/// portable Git, stale temp folders; see `nib_web::cleanup`). Never touches the exe. Returns what was done.
pub fn purge() -> Vec<String> { purge_opt(false) }

pub fn purge_opt(force: bool) -> Vec<String> {
    let mut out = vec![];
    match uninstall_menu_opt(force) { Ok(m) => out.push(m), Err(e) => out.push(e) }
    match path_remove_exe() { Ok(m) => out.push(m), Err(e) => out.push(e) }
    match crate::assoc::uninstall(force) { Ok(m) => out.push(m), Err(e) => out.push(e) }
    out.extend(nib_web::cleanup::remove_all().0);
    out
}

// ---------------- package identity of this process ----------------
extern "system" { fn GetCurrentPackageFullName(len: *mut u32, name: *mut u16) -> i32; }

/// Full package name when this process runs with package identity (e.g. inherited from the Explorer surrogate), else None.
pub fn pkg_identity() -> Option<String> {
    let mut n = 0u32;
    let r = unsafe { GetCurrentPackageFullName(&mut n, std::ptr::null_mut()) };
    if r != 122 || n == 0 { return None; } // ERROR_INSUFFICIENT_BUFFER = has identity; 15700 = none
    let mut b = vec![0u16; n as usize];
    let r = unsafe { GetCurrentPackageFullName(&mut n, b.as_mut_ptr()) };
    (r == 0).then(|| String::from_utf16_lossy(&b[..(n as usize).saturating_sub(1)]))
}

// ---------------- console for CLI commands (GUI subsystem build) ----------------
extern "system" {
    fn AttachConsole(pid: u32) -> i32;
    fn GetStdHandle(n: u32) -> isize;
    fn SetStdHandle(n: u32, h: isize) -> i32;
}

/// Make println!/eprintln! usable from a GUI-subsystem exe. A std handle that is already valid (redirected to a pipe or
/// file, e.g. an agent capturing output) is kept; an invalid one is bound to the parent console (never AllocConsole).
pub fn attach_console() {
    use std::os::windows::io::IntoRawHandle;
    let bad = |h: isize| h == 0 || h == -1;
    unsafe {
        let (o, e) = (GetStdHandle(0xFFFF_FFF5), GetStdHandle(0xFFFF_FFF4));
        if !bad(o) && !bad(e) { return; }
        AttachConsole(0xFFFF_FFFF); // ATTACH_PARENT_PROCESS; fails harmlessly without a parent console
        for (id, cur) in [(0xFFFF_FFF5u32, o), (0xFFFF_FFF4u32, e)] {
            if !bad(cur) { continue; }
            if let Ok(f) = std::fs::OpenOptions::new().write(true).open("CONOUT$") { SetStdHandle(id, f.into_raw_handle() as isize); }
        }
    }
}

/// Handle `--install-menu | --uninstall-menu | --purge | --status | --associate | --unassociate | --assoc-status`. Returns true when handled.
pub fn cli(a: &[String]) -> bool {
    let Some(c) = a.get(1).map(String::as_str) else { return false };
    if !matches!(c, "--install-menu" | "--install" | "--uninstall-menu" | "--uninstall" | "--purge" | "--status" | "--add-to-path" | "--remove-path" | "--path-status" | "--associate" | "--unassociate" | "--assoc-status") { return false; }
    attach_console();
    let mut code = 0;
    let flag = |f: &str| a.iter().any(|x| x == f);
    match c {
        "--install-menu" | "--install" => {
            match install_menu() { Ok(m) => println!("{m}"), Err(e) => { println!("{e}"); code = 1 } }
            if flag("--add-to-path") { match path_add_exe() { Ok(m) => println!("{m}"), Err(e) => { println!("{e}"); code = 1 } } }
            if flag("--associate") { match crate::assoc::install() { Ok(r) => println!("{}", r.text()), Err(e) => { println!("{e}"); code = 1 } } }
        }
        "--uninstall-menu" | "--uninstall" => {
            match uninstall_menu_opt(flag("--force")) { Ok(m) => println!("{m}"), Err(e) => { println!("{e}"); code = 1 } }
            match path_remove_exe() { Ok(m) => println!("{m}"), Err(e) => { println!("{e}"); code = 1 } }
            match crate::assoc::uninstall(flag("--force")) { Ok(m) => println!("{m}"), Err(e) => { println!("{e}"); code = 1 } }
        }
        "--associate" => match crate::assoc::install() { Ok(r) => println!("{}", r.text()), Err(e) => { println!("{e}"); code = 1 } },
        "--unassociate" => match crate::assoc::uninstall(flag("--force")) { Ok(m) => println!("{m}"), Err(e) => { println!("{e}"); code = 1 } },
        "--assoc-status" => {
            println!("Default editor: {}", crate::assoc::summary());
            if crate::assoc::registered() { println!("{}", crate::assoc::report().text()); }
        }
        "--add-to-path" => match path_add_exe() { Ok(m) => println!("{m}"), Err(e) => { println!("{e}"); code = 1 } },
        "--remove-path" => match path_remove_exe() { Ok(m) => println!("{m}"), Err(e) => { println!("{e}"); code = 1 } },
        "--path-status" => println!("{}", path_status()),
        "--purge" => {
            for l in purge_opt(flag("--force")) { println!("{l}"); }
            println!("Only the program itself is left. To uninstall {} completely, delete this file yourself: {}", branding::APP_NAME, exe().display());
        }
        _ => {
            println!("exe:        {}", exe().display());
            println!("mode:       {}", if portable() { format!("portable ({} next to exe)", branding::DATA_DIR) } else { format!("installed (%APPDATA%\\{})", branding::APP_NAME) });
            println!("data dir:   {} ({})", data_dir().display(), if data_dir().exists() { "exists" } else { "not created" });
            println!("identity:   {}", pkg_identity().unwrap_or_else(|| "none".into()));
            for l in menu_summary().lines() { println!("menu:       {l}"); }
            println!("path:       {}", path_status());
            println!("git:        {}", nib_web::gitbin::describe());
        }
    }
    if code != 0 { std::process::exit(code); }
    true
}

// ---------------- PATH (HKCU\Environment, Win32 registry API; never setx, it truncates at 1024 chars) ----------------
#[link(name = "advapi32")]
extern "system" {
    fn RegOpenKeyExW(h: isize, sub: *const u16, opt: u32, sam: u32, out: *mut isize) -> i32;
    fn RegQueryValueExW(h: isize, name: *const u16, rsv: *mut u32, ty: *mut u32, data: *mut u8, len: *mut u32) -> i32;
    fn RegSetValueExW(h: isize, name: *const u16, rsv: u32, ty: u32, data: *const u8, len: u32) -> i32;
    fn RegCloseKey(h: isize) -> i32;
}
#[link(name = "user32")]
extern "system" { fn SendMessageTimeoutW(h: isize, msg: u32, w: usize, l: isize, flags: u32, timeout: u32, res: *mut usize) -> isize; }

const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;

fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() }

/// Replace %NAME% with its value when `get` knows it; unknown variables stay literal.
pub fn expand_vars(s: &str, get: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find('%') {
            Some(j) if j > 0 && get(&after[..j]).is_some() => { out.push_str(&get(&after[..j]).unwrap_or_default()); rest = &after[j + 1..]; }
            Some(j) if j > 0 => { out.push('%'); out.push_str(&after[..j]); rest = &after[j..]; } // keep the closing % as the next opener candidate
            _ => { out.push('%'); rest = after; }
        }
    }
    out.push_str(rest);
    out
}

fn strip_verbatim(s: &str) -> String {
    if let Some(r) = s.strip_prefix(r"\\?\UNC\") { format!(r"\\{r}") } else { s.strip_prefix(r"\\?\").unwrap_or(s).to_string() }
}

/// Comparison key of one PATH entry: quotes and spaces trimmed, %VARS% expanded, `/` as `\`, canonical form when the
/// folder exists (resolves short 8.3 names), no trailing slash, lower case.
pub fn path_key(entry: &str, get: &dyn Fn(&str) -> Option<String>, canon: &dyn Fn(&str) -> Option<String>) -> String {
    let e = expand_vars(entry.trim().trim_matches('"'), get).replace('/', "\\");
    let e = canon(&e).map(|c| strip_verbatim(&c)).unwrap_or(e);
    let t = e.trim_end_matches('\\');
    let t = if t.len() == 2 && t.ends_with(':') { format!("{t}\\") } else { t.to_string() };
    t.to_lowercase()
}

fn real_key(entry: &str) -> String {
    path_key(entry, &|n| std::env::var(n).ok(), &|p| std::fs::canonicalize(p).ok().map(|c| c.to_string_lossy().into_owned()))
}

/// True when some non-empty entry of `cur` has the key of `dir`.
pub fn path_contains(cur: &str, dir: &str, key: &dyn Fn(&str) -> String) -> bool {
    let k = key(dir);
    cur.split(';').filter(|e| !e.trim().is_empty()).any(|e| key(e) == k)
}

/// `cur` with `dir` appended; None when it is already there. Existing text is kept byte for byte.
pub fn path_add(cur: &str, dir: &str, key: &dyn Fn(&str) -> String) -> Option<String> {
    if path_contains(cur, dir, key) { return None; }
    Some(if cur.split(';').all(|e| e.trim().is_empty()) { dir.to_string() } else if cur.ends_with(';') { format!("{cur}{dir}") } else { format!("{cur};{dir}") })
}

/// `cur` without the entries equal to `dir` or flagged by `stale`; every other segment stays byte-identical.
/// Returns the new text and how many entries were dropped.
pub fn path_remove(cur: &str, dir: &str, key: &dyn Fn(&str) -> String, stale: &dyn Fn(&str) -> bool) -> (String, usize) {
    let k = key(dir);
    let mut n = 0;
    let keep: Vec<&str> = cur.split(';').filter(|e| {
        let hit = !e.trim().is_empty() && (key(e) == k || stale(e));
        if hit { n += 1; }
        !hit
    }).collect();
    (keep.join(";"), n)
}

fn exe_dir_canon() -> Result<String, String> {
    let d = std::fs::canonicalize(exe_dir()).map_err(|e| format!("cannot resolve the program folder: {e}"))?;
    Ok(strip_verbatim(&d.to_string_lossy()))
}

/// A leftover entry of ours: a folder named "nib" that no longer exists (copy moved or deleted).
fn stale_entry(e: &str) -> bool {
    let x = expand_vars(e.trim().trim_matches('"'), &|n| std::env::var(n).ok());
    let p = Path::new(&x);
    !p.exists() && p.file_name().map(|n| n.to_string_lossy().eq_ignore_ascii_case("nib")).unwrap_or(false)
}

fn open_env(sam: u32) -> Result<isize, String> {
    let mut h = 0isize;
    let r = unsafe { RegOpenKeyExW(0x8000_0001u32 as i32 as isize, wide("Environment").as_ptr(), 0, sam, &mut h) };
    if r == 0 { Ok(h) } else { Err(format!("cannot open HKCU\\Environment (error {r})")) }
}

/// Current user Path: (text, registry type), None when the value does not exist.
fn read_user_path() -> Result<Option<(String, u32)>, String> {
    let h = open_env(0x1)?;
    let name = wide("Path");
    let res = (|| {
        for _ in 0..4 {
            let (mut ty, mut len) = (0u32, 0u32);
            let r = unsafe { RegQueryValueExW(h, name.as_ptr(), std::ptr::null_mut(), &mut ty, std::ptr::null_mut(), &mut len) };
            if r == 2 { return Ok(None); }
            if r != 0 { return Err(format!("cannot read the user Path (error {r})")); }
            let mut buf = vec![0u8; len as usize + 4];
            let mut got = buf.len() as u32;
            let r = unsafe { RegQueryValueExW(h, name.as_ptr(), std::ptr::null_mut(), &mut ty, buf.as_mut_ptr(), &mut got) };
            if r == 234 { continue; } // ERROR_MORE_DATA: changed meanwhile
            if r != 0 { return Err(format!("cannot read the user Path (error {r})")); }
            if ty != REG_SZ && ty != REG_EXPAND_SZ { return Err(format!("the user Path has an unexpected registry type ({ty}); left untouched")); }
            let mut u: Vec<u16> = buf[..got as usize].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            while u.last() == Some(&0) { u.pop(); }
            return Ok(Some((String::from_utf16(&u).map_err(|_| "the user Path is not valid UTF-16; left untouched".to_string())?, ty)));
        }
        Err("the user Path keeps changing; try again".to_string())
    })();
    unsafe { RegCloseKey(h) };
    res
}

fn write_user_path(text: &str, ty: u32) -> Result<(), String> {
    if text.split(';').all(|e| e.trim().is_empty()) { return Err("refusing to write an empty Path".into()); }
    let h = open_env(0x2)?;
    let w = wide(text);
    let bytes: Vec<u8> = w.iter().flat_map(|c| c.to_le_bytes()).collect();
    let r = unsafe { RegSetValueExW(h, wide("Path").as_ptr(), 0, ty, bytes.as_ptr(), bytes.len() as u32) };
    unsafe { RegCloseKey(h) };
    if r != 0 { return Err(format!("cannot write the user Path (error {r})")); }
    // Tell Explorer and new processes (2 s cap per hung window).
    let mut res = 0usize;
    unsafe { SendMessageTimeoutW(0xFFFF, 0x1A, 0, wide("Environment").as_ptr() as isize, 2, 2000, &mut res) };
    Ok(())
}

/// Text for --path-status, --status and About.
pub fn path_status() -> String {
    let dir = match exe_dir_canon() { Ok(d) => d, Err(e) => return e };
    match read_user_path() {
        Err(e) => e,
        Ok(None) => format!("not on PATH ({dir})"),
        Ok(Some((cur, _))) => if path_contains(&cur, &dir, &real_key) { format!("on PATH ({dir})") } else { format!("not on PATH ({dir})") },
    }
}

/// Is the program folder on the user PATH (None when the registry could not be read).
pub fn path_on() -> Option<bool> {
    let dir = exe_dir_canon().ok()?;
    Some(read_user_path().ok()?.map(|(c, _)| path_contains(&c, &dir, &real_key)).unwrap_or(false))
}

pub fn path_add_exe() -> Result<String, String> {
    let dir = exe_dir_canon()?;
    if dir.contains(';') || dir.contains('"') { return Err(format!("the folder name contains ';' or a quote and cannot be put on PATH: {dir}")); }
    let (cur, ty) = read_user_path()?.unwrap_or((String::new(), REG_EXPAND_SZ));
    match path_add(&cur, &dir, &real_key) {
        None => Ok(format!("Already on the user PATH: {dir}")),
        Some(n) => { write_user_path(&n, ty)?; Ok(format!("Added to the user PATH: {dir}\nOpen a new terminal to use `{}`.", branding::BIN_NAME)) }
    }
}

pub fn path_remove_exe() -> Result<String, String> {
    let dir = exe_dir_canon()?;
    let Some((cur, ty)) = read_user_path()? else { return Ok("Not on the user PATH (nothing to remove)".into()) };
    let (n, k) = path_remove(&cur, &dir, &real_key, &stale_entry);
    if k == 0 { return Ok("Not on the user PATH (nothing to remove)".into()); }
    if n.split(';').all(|e| e.trim().is_empty()) { return Err("Our entry is the only one in the user PATH; left it in place rather than writing an empty Path".into()); }
    write_user_path(&n, ty)?;
    Ok(format!("Removed from the user PATH: {dir}{}", if k > 1 { format!(" (+{} stale entr{})", k - 1, if k == 2 { "y" } else { "ies" }) } else { String::new() }))
}

#[cfg(test)]
mod path_tests {
    use super::*;
    fn env(n: &str) -> Option<String> { match n.to_lowercase().as_str() { "userprofile" => Some(r"C:\Users\Ü".into()), _ => None } }
    fn k(e: &str) -> String { path_key(e, &env, &|_| None) }

    #[test]
    fn key_normalises() {
        assert_eq!(k(r#" "C:\Tools\Nib\" "#), r"c:\tools\nib");
        assert_eq!(k("C:/Tools/Nib"), r"c:\tools\nib");
        assert_eq!(k(r"%USERPROFILE%\bin"), r"c:\users\ü\bin");
        assert_eq!(k(r"%UNKNOWN%\bin"), r"%unknown%\bin");
        assert_eq!(k("C:"), r"c:\");
        assert_eq!(k(r"C:\"), r"c:\");
        let canon = |_: &str| Some(r"\\?\C:\Program Files\Nib".to_string());
        assert_eq!(path_key("PROGRA~1\\nib", &env, &canon), r"c:\program files\nib");
    }
    #[test]
    fn expand() {
        assert_eq!(expand_vars("100%", &env), "100%");
        assert_eq!(expand_vars("%%x%USERPROFILE%", &env), r"%%xC:\Users\Ü");
        assert_eq!(expand_vars("%a%b%USERPROFILE%", &env), r"%a%bC:\Users\Ü");
    }
    #[test]
    fn add_cases() {
        let d = r"D:\tools\ünï dir";
        assert_eq!(path_add("", d, &k).as_deref(), Some(d));
        assert_eq!(path_add(r"C:\a;%USERPROFILE%\b", d, &k).as_deref(), Some(r"C:\a;%USERPROFILE%\b;D:\tools\ünï dir"));
        assert_eq!(path_add(r"C:\a;", d, &k).as_deref(), Some(r"C:\a;D:\tools\ünï dir"));
        assert_eq!(path_add(r"C:\a;;d:\TOOLS\ÜNÏ DIR\", d, &k), None);
        assert_eq!(path_add(r"C:\a;D:/tools/ünï dir", d, &k), None);
        assert_eq!(path_add(r#"C:\a;"D:\tools\ünï dir""#, d, &k), None);
        assert_eq!(path_add(r"%USERPROFILE%\x", r"C:\Users\Ü\x", &k), None); // expanded vs literal
        assert_eq!(path_add(" ; ;", d, &k).as_deref(), Some(r"D:\tools\ünï dir"));
    }
    #[test]
    fn remove_cases() {
        let d = r"D:\tools\ünï dir";
        let none = |_: &str| false;
        assert_eq!(path_remove(r"C:\a;D:\tools\ünï dir;%USERPROFILE%\b", d, &k, &none), (r"C:\a;%USERPROFILE%\b".to_string(), 1));
        assert_eq!(path_remove(r"C:\a;;d:\tools\ünï dir\;C:\z;", d, &k, &none), (r"C:\a;;C:\z;".to_string(), 1)); // empties and the rest untouched
        assert_eq!(path_remove(r"C:\a;;B", d, &k, &none), (r"C:\a;;B".to_string(), 0));
        assert_eq!(path_remove(r"D:\tools\ünï dir;D:/tools/ünï dir", d, &k, &none), (String::new(), 2));
        assert_eq!(path_remove(r"C:\a;D:\old\Nib;C:\b", d, &k, &|e| e.ends_with("Nib")), (r"C:\a;C:\b".to_string(), 1));
    }
}
}

#[cfg(not(windows))]
mod unix {
    use super::*;

    const NOT_HERE: &str = "Not available on this system (Windows only).";
    #[cfg(feature = "testhooks")]
    pub fn pkg_identity() -> Option<String> { None }
    pub fn attach_console() {}
    pub fn install_menu() -> Result<String, String> { Err(NOT_HERE.into()) }
    pub fn uninstall_menu() -> Result<String, String> { Err(NOT_HERE.into()) }
    pub fn path_on() -> Option<bool> { None }
    pub fn path_add_exe() -> Result<String, String> { Err(NOT_HERE.into()) }
    pub fn path_remove_exe() -> Result<String, String> { Err(NOT_HERE.into()) }

    pub fn path_status() -> String {
        let dir = exe_dir();
        let on = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).any(|d| d == dir)).unwrap_or(false);
        if on { "on PATH".into() } else { format!("not on PATH (link {} into a PATH folder, e.g. ~/.local/bin)", exe().display()) }
    }

    pub fn menu_status_text() -> String {
        format!("Default editor: {}\nPATH: {}\n{}: {}", crate::assoc::summary(), path_status(), if portable() { "Portable data" } else { "Data" }, data_dir().display())
    }

    /// Remove the default-editor entry and every file Nib created or downloaded. Never touches the exe.
    pub fn purge() -> Vec<String> { purge_opt(false) }
    pub fn purge_opt(force: bool) -> Vec<String> {
        let mut out = vec![];
        match crate::assoc::uninstall(force) { Ok(m) => out.push(m), Err(e) => out.push(e) }
        out.extend(nib_web::cleanup::remove_all().0);
        out
    }

    /// Handle `--purge | --status | --associate | --unassociate | --assoc-status`; the Windows-only flags say so. Returns true when handled.
    pub fn cli(a: &[String]) -> bool {
        let Some(c) = a.get(1).map(String::as_str) else { return false };
        if !matches!(c, "--install-menu" | "--install" | "--uninstall-menu" | "--uninstall" | "--purge" | "--status" | "--add-to-path" | "--remove-path" | "--path-status" | "--associate" | "--unassociate" | "--assoc-status") { return false; }
        let mut code = 0;
        let flag = |f: &str| a.iter().any(|x| x == f);
        match c {
            "--install-menu" | "--install" | "--uninstall-menu" | "--uninstall" | "--add-to-path" | "--remove-path" => { println!("{c}: {NOT_HERE}"); code = 1 }
            "--associate" => match crate::assoc::install() { Ok(r) => println!("{}", r.text()), Err(e) => { println!("{e}"); code = 1 } },
            "--unassociate" => match crate::assoc::uninstall(flag("--force")) { Ok(m) => println!("{m}"), Err(e) => { println!("{e}"); code = 1 } },
            "--assoc-status" => {
                println!("Default editor: {}", crate::assoc::summary());
                if crate::assoc::registered() { println!("{}", crate::assoc::report().text()); }
            }
            "--path-status" => println!("{}", path_status()),
            "--purge" => {
                for l in purge_opt(flag("--force")) { println!("{l}"); }
                println!("Only the program itself is left. To uninstall {} completely, delete this file yourself: {}", branding::APP_NAME, exe().display());
            }
            _ => {
                println!("exe:        {}", exe().display());
                println!("mode:       {}", if portable() { format!("portable ({} next to exe)", branding::DATA_DIR) } else { "installed".to_string() });
                println!("data dir:   {} ({})", data_dir().display(), if data_dir().exists() { "exists" } else { "not created" });
                println!("default editor: {}", crate::assoc::summary());
                println!("path:       {}", path_status());
                println!("git:        {}", nib_web::gitbin::describe());
            }
        }
        if code != 0 { std::process::exit(code); }
        true
    }
}

/// Path of a `file://` URL as macOS hands it over for Open With / a Finder double-click: optional `localhost` host, percent-decoded.
/// None for other schemes, remote hosts, relative paths and NUL bytes.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub fn file_url_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let path = match rest.strip_prefix("localhost") { Some(p) => p, None => rest };
    let path = path.split(['?', '#']).next().unwrap_or("");
    if !path.starts_with('/') { return None; }
    let (b, mut out, mut i) = (path.as_bytes(), Vec::with_capacity(path.len()), 0);
    while i < b.len() {
        if b[i] == b'%' {
            let h = b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok())?;
            out.push(h);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    if out.contains(&0) { return None; }
    #[cfg(unix)]
    { use std::os::unix::ffi::OsStringExt; Some(PathBuf::from(std::ffi::OsString::from_vec(out))) }
    #[cfg(not(unix))]
    { String::from_utf8(out).ok().map(PathBuf::from) }
}

#[cfg(test)]
mod url_tests {
    use super::*;
    #[test]
    fn file_urls_decode() {
        let p = |u: &str| file_url_path(u).map(|p| p.to_string_lossy().replace('\\', "/"));
        assert_eq!(p("file:///Users/a/b.txt").as_deref(), Some("/Users/a/b.txt"));
        assert_eq!(p("file://localhost/Users/a%20b/%C4%91.md").as_deref(), Some("/Users/a b/\u{111}.md"));
        assert_eq!(p("file:///a/100%25/x%23y").as_deref(), Some("/a/100%/x#y"));
        assert_eq!(p("file:///a/b?x=1#frag").as_deref(), Some("/a/b"));
        assert_eq!(p("http://x/a"), None);
        assert_eq!(p("file://server/share/a"), None);
        assert_eq!(p("file:///a/%zz"), None);
        assert_eq!(p("file:///a/%00"), None);
        assert_eq!(p("file:///a/%4"), None);
    }
}
