//! Console entry points of the GUI-subsystem exe (`nib serve|preview|changes|status|stop|help|--version`) and the
//! background web share started from the File menu.
use crate::{branding, sys};
use std::{path::{Path, PathBuf}, process::{Command, Stdio}, sync::Mutex};

const HELP: &str = "\
nib - tiny code editor with a web view for review (and editing) from a phone

Usage
  nib [PATH...]                       open files/folders in the editor
  nib serve [PATH...] [options]       start the web view (default: current folder, 127.0.0.1)
  nib preview PATH [--line N] [--diff] [--changes] [--json]
                                      print a link to PATH; reuses or starts a server
  nib changes [DIR] [--json]          link to the git changes review of DIR
  nib status [--json]                 list running servers
  nib stop [--port N]                 stop servers (also: nib serve --stop)
  nib setup git [--winget]            get git if the machine has none: portable Git next to nib.exe
                                      (official MinGit, SHA-256 checked; falls back to winget)
  nib uninstall [--yes]               remove the right-click menu, the PATH entry, the file types and every file Nib
                                      created or downloaded (data, logs, portable git); only nib.exe stays
  nib --version | help

Agents: nib help agents                      copy-paste recipes (start here)
  nib preview src/main.rs --line 42 --json    one JSON line with the url (starts a loopback server if needed)
  nib preview src/main.rs --diff --json       link to the file's git diff
  nib changes --tailscale --json              review link for the working-tree changes, opens on your phone
  nib stop                                    stop the servers

serve options: --addr IP  --port N  --lan  --tailscale  --ttl 8h  --idle-timeout D  --background  --json
               --token T  --allow-secrets-files  --trust-git  --log FILE
               --read-only    no write mode. Default: write mode (stage/discard/commit/save/resolve conflicts) on
                              for `nib serve` on localhost and --tailscale; preview / changes links are read-only
                              unless --allow-edit; --lan is always read-only. The browser enters the printed
                              'arm code: XXXX-XXXX', except on your own Tailscale devices (checked with tailscale
                              whois; 30 min idle / 8 h max). --allow-edit: fail instead of read-only.

PATH setup (user PATH, no admin): nib --add-to-path | --remove-path | --path-status
               nib --install-menu --add-to-path   (also --uninstall-menu, --purge remove the PATH entry)
Default editor (double-click opens code and text files in Nib; per user, no admin, undone by --unassociate):
               nib --associate | --unassociate [--force] | --assoc-status
               Windows lets only you switch a type you gave to another app: Settings > Default apps > Nib.

Security: no terminal, nothing runs; writes are git stage/discard/commit and text saves only (--read-only: none). Every request needs a random
token (128 bit) printed in the url. By default it listens on 127.0.0.1 only; --lan serves plain HTTP (the token
can be sniffed on untrusted networks), --tailscale binds only the Tailscale address (preferred).
Secret files (.env, keys, credentials) are hidden unless --allow-secrets-files. Stops after 8 h by default.
Exit codes: 0 ok, 1 error, 2 usage.
";

/// The help text; off Windows the Windows-only parts (PATH in the registry, MinGit, right-click menu) are swapped for their Unix twins.
fn help() -> String {
    #[cfg(windows)]
    { HELP.to_string() }
    #[cfg(not(windows))]
    {
        HELP.replace("  nib setup git [--winget]            get git if the machine has none: portable Git next to nib.exe
                                      (official MinGit, SHA-256 checked; falls back to winget)
",
                     "  nib setup git                       print how to install git with your package manager if the machine has none
")
            .replace("remove the right-click menu, the PATH entry, the file types and every file Nib
                                      created or downloaded (data, logs, portable git); only nib.exe stays",
                     "remove the default-editor entry and every file Nib created
                                      (data, logs); only the nib program stays")
            .replace("PATH setup (user PATH, no admin): nib --add-to-path | --remove-path | --path-status
               nib --install-menu --add-to-path   (also --uninstall-menu, --purge remove the PATH entry)
", "")
            .replace("Default editor (double-click opens code and text files in Nib; per user, no admin, undone by --unassociate):",
                     "Default editor (Linux: nib.desktop + xdg-mime in your home folder; undone by --unassociate):")
            .replace("               Windows lets only you switch a type you gave to another app: Settings > Default apps > Nib.
", "")
    }
}

/// Does this command line (program name first) ask for a console command instead of the GUI?
pub fn is_cli_args(a: &[String]) -> bool {
    matches!(a.get(1).map(String::as_str), Some("serve" | "preview" | "changes" | "status" | "stop" | "help" | "agents" | "web" | "setup" | "uninstall" | "clean" | "--help" | "-h" | "--version" | "-V"))
}

/// Runs the command, returns the exit code. Output is written to the (possibly redirected) std handles and flushed.
pub fn run(a: &[String]) -> i32 {
    use std::io::Write;
    sys::attach_console();
    // Same state-file folder as the editor (portable / installed), whatever the web crate would guess.
    std::env::set_var("NIB_DATA_DIR", sys::data_dir());
    let code = match a.get(1).map(String::as_str) {
        Some("--version" | "-V") => { println!("{} {}", branding::BIN_NAME, env!("CARGO_PKG_VERSION")); 0 }
        Some("help") if a.len() == 2 => { print!("{}", help()); 0 }
        Some("--help" | "-h") => { print!("{}", help()); 0 }
        Some("uninstall" | "clean") => uninstall(&a[2..]),
        Some("web") => nib_web::cli_main(&a[2..]),
        _ => nib_web::cli_main(&a[1..]),
    };
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    code
}

/// `nib uninstall`: menu + PATH + every file Nib made (`sys::purge_opt`), after a confirmation.
fn uninstall(rest: &[String]) -> i32 {
    let has = |f: &str| rest.iter().any(|x| x == f);
    if let Some(bad) = rest.iter().find(|x| !matches!(x.as_str(), "--yes" | "-y" | "--force")) {
        eprintln!("error: unknown option {bad}\n(usage: nib uninstall [--yes] [--force])");
        return 2;
    }
    if !has("--yes") && !has("-y") {
        let q = format!("Remove the right-click menu, the PATH entry and every file {} created or downloaded (settings, logs, portable git)?", branding::APP_NAME);
        match nib_web::ask(&q, false) {
            Some(true) => {}
            Some(false) => { println!("nothing deleted"); return 1; }
            None => { eprintln!("error: add --yes to confirm (no interactive console)"); return 2; }
        }
    }
    for l in sys::purge_opt(has("--force")) { println!("{l}"); }
    println!("Done. Only the program itself is left: delete {} to finish.", sys::exe().display());
    0
}

// ---------------------------------------------------------------- PATH state cache (menu label)
static PATH_ON: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0); // 0 unknown, 1 on, 2 off

/// Is our folder on the user PATH (cached; the registry is read once and after each change).
pub fn path_on_cached() -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    if PATH_ON.load(Relaxed) == 0 { path_refresh(); }
    PATH_ON.load(Relaxed) == 1
}

pub fn path_refresh() { PATH_ON.store(if sys::path_on() == Some(true) { 1 } else { 2 }, std::sync::atomic::Ordering::Relaxed); }

// ---------------------------------------------------------------- Share over web (GUI)

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ShareMode { Loopback, Tailscale, Lan }

impl ShareMode {
    fn flag(self) -> Option<&'static str> { match self { ShareMode::Loopback => None, ShareMode::Tailscale => Some("--tailscale"), ShareMode::Lan => Some("--lan") } }
    pub fn label(self) -> &'static str { match self { ShareMode::Loopback => "Loopback only", ShareMode::Tailscale => "Tailscale", ShareMode::Lan => "LAN" } }
}

/// A server started by this window.
#[derive(Clone, Debug)]
pub struct ShareRun { pub port: u16, pub url: String, pub mode: ShareMode, pub root: PathBuf, pub keep: bool }

/// What the Share dialog is showing.
#[derive(Clone)]
pub enum Share { Choose(PathBuf), Starting(PathBuf, ShareMode), Running(ShareRun), Failed(String) }

static RUN: Mutex<Option<ShareRun>> = Mutex::new(None);

pub fn share_running() -> Option<ShareRun> { RUN.lock().ok().and_then(|g| g.clone()) }

pub fn share_set_keep(keep: bool) { if let Ok(mut g) = RUN.lock() { if let Some(r) = g.as_mut() { r.keep = keep; } } }

/// Run this exe as a console command with captured output (the GUI process has no usable stdout of its own).
fn run_self(args: &[&str]) -> Result<(i32, String, String), String> {
    let mut cmd = Command::new(sys::exe());
    cmd.args(args).env("NIB_DATA_DIR", sys::data_dir());
    nib_web::sys::no_window(&mut cmd);
    let o = cmd.stdin(Stdio::null()).output().map_err(|e| format!("cannot start {}: {e}", branding::BIN_NAME))?;
    Ok((o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned()))
}

/// Starts the background server for `root` (blocking: call from a background thread).
pub fn share_start(root: &Path, mode: ShareMode) -> Result<ShareRun, String> {
    let r = root.to_string_lossy().into_owned();
    let mut args = vec!["serve", r.as_str(), "--background", "--json"];
    if let Some(f) = mode.flag() { args.push(f); }
    let (code, out, err) = run_self(&args)?;
    if code != 0 {
        let m = err.lines().chain(out.lines()).find(|l| !l.trim().is_empty()).unwrap_or("unknown error");
        return Err(m.trim_start_matches("error: ").to_string());
    }
    let (url, port) = parse_start(&out)?;
    let run = ShareRun { port, url, mode, root: root.to_path_buf(), keep: false };
    if let Ok(mut g) = RUN.lock() { *g = Some(run.clone()); }
    Ok(run)
}

/// Reads the `--json` object printed by `serve --background`.
pub fn parse_start(out: &str) -> Result<(String, u16), String> {
    let line = out.lines().find(|l| l.trim_start().starts_with('{')).ok_or("the server printed no result")?;
    let v: serde_json::Value = serde_json::from_str(line).map_err(|e| format!("bad server output: {e}"))?;
    let url = v.get("url").and_then(|u| u.as_str()).ok_or("the server result has no url")?.to_string();
    let port = v.get("port").and_then(|p| p.as_u64()).and_then(|p| u16::try_from(p).ok()).ok_or("the server result has no port")?;
    Ok((url, port))
}

/// Stops the server started by this window (blocking).
pub fn share_stop() -> Result<(), String> {
    let Some(r) = share_running() else { return Ok(()) };
    let p = r.port.to_string();
    let (code, out, err) = run_self(&["stop", "--port", &p])?;
    if code != 0 && !err.contains("no running server") {
        return Err(err.lines().next().map(|l| l.trim_start_matches("error: ").to_string()).unwrap_or(out));
    }
    if let Ok(mut g) = RUN.lock() { *g = None; }
    Ok(())
}

/// Window closing: stop our server unless the user chose to keep it. Does not wait (a detached `nib stop` finishes it).
pub fn share_on_exit() {
    let Some(r) = share_running() else { return };
    if r.keep { return; }
    let mut cmd = Command::new(sys::exe());
    cmd.args(["stop", "--port", &r.port.to_string()]).env("NIB_DATA_DIR", sys::data_dir());
    nib_web::sys::detached(&mut cmd);
    let _ = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;
    fn v(a: &[&str]) -> Vec<String> { a.iter().map(|s| s.to_string()).collect() }

    #[test]
    fn dispatch() {
        for c in ["serve", "preview", "changes", "status", "stop", "help", "--help", "-h", "--version", "-V", "web"] { assert!(is_cli_args(&v(&["nib", c, "x"])), "{c}"); }
        assert!(!is_cli_args(&v(&["nib"])));
        assert!(!is_cli_args(&v(&["nib", "C:/proj"])));
        assert!(!is_cli_args(&v(&["nib", "--light"])));
        assert!(!is_cli_args(&v(&["nib", "--add-to-path"]))); // handled by sys::cli
        assert!(!is_cli_args(&v(&["nib", "./serve"])));
        assert!(!is_cli_args(&v(&["nib", "x", "serve"])));
    }

    #[test]
    fn start_output() {
        let o = "{\"url\":\"http://127.0.0.1:5000/?t=abc\",\"port\":5000,\"pid\":4}\n";
        assert_eq!(parse_start(o).unwrap(), ("http://127.0.0.1:5000/?t=abc".to_string(), 5000));
        assert!(parse_start("url: x\n").is_err());
        assert!(parse_start("{\"url\":\"u\"}").is_err());
    }
}
