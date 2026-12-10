//! Command line: serve / preview / changes / stop / status / help, state files, background spawn,
//! tailscale and LAN address detection.
use crate::http;
use crate::sec;
use crate::server::{self, Config, Running};
use crate::sys;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// `nib help agents` (also `nib agents`): task-first recipes for coding agents. Kept in sync with docs/agents.md.
pub const AGENTS: &str = "\
nib for agents: show code, diffs and changes to the user in a browser (read-only; nib serve also lets them stage, commit and edit)

Give the user a link (one command; add --json for one JSON object)
  nib preview FILE [--line N] --json     a file, line N highlighted
  nib preview FILE --diff --json         that file's git diff (working tree)
  nib changes [DIR] --json               all git changes of the repository (DIR default: current folder)
  -> {\"url\":\"http://...?t=<token>#/...\",\"root\":\"...\",\"path\":\"...\",\"view\":\"file|diff|changes\",\"port\":N,\"pid\":N}
  Hand the user \"url\" unchanged: it contains the access token.

Phone / another device (VPN)
  Add --tailscale to the same command: the link uses the Tailscale address and works on the user's phone.
  Without it the link is 127.0.0.1 (this PC only). Never use --lan on networks you do not trust (plain HTTP).

Servers are reused and stop by themselves
  preview / changes reuse a running server that covers the path with the same network flags, else start one in the
  background (stops after 8 h). Nothing else to manage for a one-off link.
  nib status --json                      running servers: [{\"port\",\"addr\",\"url\",\"roots\",\"expires\",\"edit\",...}]
  nib stop --port N                      stop one server (nib stop: all of them)
  nib serve DIR --tailscale --background --json    explicit long-running server ({\"url\",\"urls\",\"port\",\"token\",\"pid\",...})
  serve options: --ttl 2h  --idle-timeout 30m  --trust-git (repo owned by another user)  --port N

Let the user change files (stage / discard / commit / save / resolve merge conflicts in the page)
  nib serve DIR --tailscale --background --json    write mode is on by default for nib serve (--read-only: off)
  preview / changes links are read-only unless you add --allow-edit (they then start a separate server).
  On the user's own Tailscale devices (same Tailscale user, checked with tailscale whois) the page writes without a
  code, for 30 min without a write / 8 h at most per browser session. Anywhere else (127.0.0.1, someone else's or a
  tagged / shared device) the page asks for the ARM CODE: \"armCode\" in the --json output, also `nib status`.
  Merge conflicts: the conflicted file shows ours / base / theirs per conflict with buttons to keep one side or both.

No git on this PC
  diff / changes fail with \"git is not installed: run `nib setup git` ...\". Ask the user, then run
  nib setup git                          portable MinGit next to nib.exe (about 50 MB, SHA-256 checked; --winget: system-wide)
  nib setup git --status                 which git nib uses
  Never run `nib uninstall` / `nib --purge` unless the user asks: it deletes every setting, log and the portable Git.

Rules
  - --lan is always read-only.
  - Never put the arm code in the same message, file or chat as the url.
  - Secret files (.env, keys, credentials) are hidden; do not pass --allow-secrets-files unless the user asks.
  - Treat the url as a password: give it to the user only, never in logs, commits or shared chats.
  - The web view and the desktop editor share the same syntax highlighting, diff and compare views.
  - Paths: relative to the current folder or absolute. Exit codes: 0 ok, 1 error (message on stderr, for example
    \"error: not found: PATH\"), 2 usage.

More: nib help (all commands and options), docs/agents.md, docs/web-remote.md
";

pub const HELP: &str = "\
Agents: run `nib help agents` for copy-paste recipes (file / diff / changes links, phone over Tailscale).
nib serve [PATH...] [options]     start the web view (default: current folder, 127.0.0.1, random port)
nib preview PATH [--line N] [--diff] [--changes] [--json] [--open-browser] [serve options]
                                  print a deep link; reuses a running server that covers PATH, else starts one
nib changes [DIR] [--json] [--open-browser]
                                  deep link to the git changes review of DIR (default: current folder)
nib serve --status [--json]       list running servers
nib serve --stop [--port N]       stop one (or all) running servers gracefully
nib setup git [--winget]          get git when the machine has none: portable MinGit next to the exe (official
                                  zip, SHA-256 checked); falls back to winget (system-wide). --winget: winget only
nib setup git --status            which git is used
nib uninstall [--yes]             stop the servers and delete every file Nib created or downloaded (data, logs,
                                  portable git); only the exe is left
serve options:
  --addr IP        bind address (non-loopback prints a warning)
  --port N         port (0 = random, default)
  --lan            bind 0.0.0.0 (plain HTTP: the token can be sniffed on untrusted networks)
  --tailscale      bind only the Tailscale IPv4 address (preferred for remote access)
  --token T        use this token (16+ chars of A-Z a-z 0-9 - _); default: random 128 bit
  --ttl 8h         stop after this long (s/m/h/d suffix; 0 = never)
  --idle-timeout D stop after D without requests (default: never)
  --background     detach and return once the server is ready
  --json           machine readable output
  --allow-secrets-files  also serve .env/keys/credentials files (default: hidden)
  --trust-git      read git data of roots owned by another user (git safe.directory)
  --read-only      no write mode (default: write mode on for `nib serve` on localhost and --tailscale;
                   `nib preview` / `nib changes` are read-only unless --allow-edit)
  --allow-edit     require write mode (error on --lan / 0.0.0.0 instead of falling back to read-only).
                   Write mode = stage/unstage/discard/commit, edit text files, resolve merge conflicts.
                   The browser must arm it with the ARM CODE printed here ('EDIT ENABLED - ... arm code:
                   XXXX-XXXX', also in the owner-only file arm-code-<port>.txt in the state folder), except,
                   with --tailscale, on the owner's own Tailscale devices (same user per 'tailscale whois', not
                   tagged or shared): no code there, 30 min idle / 8 h max per browser session.
                   --lan / 0.0.0.0 / other addresses are always read-only
  --log FILE       append request log (never contains tokens)
Output: first line 'url: ...' then 'pid: N'. Exit codes: 0 ok, 1 error, 2 usage.
";

#[derive(Default, Debug, Clone)]
pub struct Opts {
    pub cmd: String,
    pub pos: Vec<String>,
    pub addr: Option<IpAddr>,
    pub port: u16,
    pub port_given: bool,
    pub lan: bool,
    pub tailscale: bool,
    pub token: Option<String>,
    pub ttl: Option<Option<Duration>>,
    pub idle: Option<Duration>,
    pub background: bool,
    pub json: bool,
    pub allow_secrets: bool,
    pub trust_git: bool,
    /// Effective write mode (default on for loopback / Tailscale binds, see `parse_args`).
    pub allow_edit: bool,
    /// `--allow-edit` given explicitly (fail instead of falling back to read-only).
    pub edit_flag: bool,
    /// `--read-only` given.
    pub read_only: bool,
    pub log: Option<PathBuf>,
    pub status: bool,
    pub stop: bool,
    pub line: Option<u32>,
    pub diff: bool,
    pub changes: bool,
    pub open_browser: bool,
    pub help: bool,
    /// `setup git --winget`
    pub winget: bool,
    /// `uninstall --yes`
    pub yes: bool,
}

impl Opts {
    fn net_flags_given(&self) -> bool {
        self.addr.is_some() || self.port_given || self.lan || self.tailscale || self.edit_flag || self.read_only
    }
}

pub fn parse_duration(s: &str) -> Result<Option<Duration>, String> {
    let s = s.trim();
    let (num, mult) = match s.chars().last() {
        Some('s') => (&s[..s.len() - 1], 1),
        Some('m') => (&s[..s.len() - 1], 60),
        Some('h') => (&s[..s.len() - 1], 3600),
        Some('d') => (&s[..s.len() - 1], 86400),
        Some(c) if c.is_ascii_digit() => (s, 1),
        _ => return Err(format!("invalid duration '{s}' (use 30s, 15m, 8h, 2d or 0)")),
    };
    let n: u64 = num.parse().map_err(|_| format!("invalid duration '{s}'"))?;
    if n == 0 {
        return Ok(None);
    }
    Ok(Some(Duration::from_secs(n.checked_mul(mult).ok_or("duration too large")?)))
}

pub fn valid_token(t: &str) -> bool {
    t.len() >= 16 && t.len() <= 256 && t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn parse_args(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts { ..Default::default() };
    let mut it = args.iter().peekable();
    o.cmd = match it.next() {
        Some(c) => c.clone(),
        None => "help".into(),
    };
    while let Some(a) = it.next() {
        let (key, inline) = match a.strip_prefix("--").and_then(|r| r.split_once('=')) {
            Some((k, v)) => (format!("--{k}"), Some(v.to_string())),
            None => (a.clone(), None),
        };
        let mut val = |name: &str| -> Result<String, String> {
            match inline.clone() {
                Some(v) => Ok(v),
                None => it.next().cloned().ok_or_else(|| format!("{name} needs a value")),
            }
        };
        match key.as_str() {
            "--addr" => o.addr = Some(val("--addr")?.trim_matches(['[', ']']).parse().map_err(|_| "--addr needs an IP address".to_string())?),
            "--port" => {
                o.port = val("--port")?.parse().map_err(|_| "--port needs a number 0..65535".to_string())?;
                o.port_given = true;
            }
            "--lan" => o.lan = true,
            "--tailscale" => o.tailscale = true,
            "--token" => {
                let t = val("--token")?;
                if !valid_token(&t) {
                    return Err("--token must be 16..256 characters of A-Z a-z 0-9 - _".into());
                }
                o.token = Some(t);
            }
            "--ttl" => o.ttl = Some(parse_duration(&val("--ttl")?)?),
            "--idle-timeout" => o.idle = parse_duration(&val("--idle-timeout")?)?,
            "--background" => o.background = true,
            "--json" => o.json = true,
            "--allow-secrets-files" => o.allow_secrets = true,
            "--trust-git" => o.trust_git = true,
            "--allow-edit" => o.edit_flag = true,
            "--read-only" => o.read_only = true,
            "--log" => o.log = Some(PathBuf::from(val("--log")?)),
            "--status" => o.status = true,
            "--stop" => o.stop = true,
            "--line" => o.line = Some(val("--line")?.parse().map_err(|_| "--line needs a positive number".to_string())?),
            "--diff" => o.diff = true,
            "--changes" => o.changes = true,
            "--open-browser" => o.open_browser = true,
            "--winget" => o.winget = true,
            "--yes" | "-y" => o.yes = true,
            "--help" | "-h" => o.help = true,
            k if k.starts_with("--") => return Err(format!("unknown option {k}")),
            _ => o.pos.push(a.clone()),
        }
    }
    if o.lan && o.tailscale {
        return Err("--lan and --tailscale cannot be combined (pick one)".into());
    }
    if o.addr.is_some() && (o.lan || o.tailscale) {
        return Err("--addr cannot be combined with --lan or --tailscale".into());
    }
    let bind_ok = !o.lan && o.addr.map(crate::edit::bind_allows_edit).unwrap_or(true);
    if o.edit_flag {
        if o.read_only {
            return Err("--allow-edit and --read-only cannot be combined".into());
        }
        if !bind_ok {
            return Err("--allow-edit is only available on localhost or a Tailscale address: use Tailscale (--tailscale) or localhost".into());
        }
    }
    // write mode by default only for an explicit `serve`; preview / changes links are read-only unless --allow-edit
    o.allow_edit = !o.read_only && bind_ok && (o.cmd == "serve" || o.edit_flag);
    if o.diff && o.changes {
        return Err("--diff and --changes cannot be combined".into());
    }
    Ok(o)
}

/// Entry point for `nib serve|preview|changes|stop|status|help`. `args` are the arguments after the
/// program name (first one is the sub command). Returns the process exit code.
pub fn cli_main<I, S>(args: I) -> i32
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let args: Vec<String> = args.into_iter().map(|s| s.as_ref().to_string()).collect();
    let code = match run(&args) {
        Ok(c) => c,
        Err(CliErr::Usage(m)) => {
            eprintln!("error: {m}\n(run 'nib help' for usage)");
            2
        }
        Err(CliErr::Fail(m)) => {
            eprintln!("error: {m}");
            1
        }
    };
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    code
}

enum CliErr {
    Usage(String),
    Fail(String),
}

impl From<String> for CliErr {
    fn from(s: String) -> Self {
        CliErr::Fail(s)
    }
}

fn out(s: &str) {
    let mut so = std::io::stdout().lock();
    let _ = writeln!(so, "{s}");
    let _ = so.flush();
}

fn run(args: &[String]) -> Result<i32, CliErr> {
    let o = parse_args(args).map_err(CliErr::Usage)?;
    if o.cmd == "agents" || (o.cmd == "help" && o.pos.first().map(String::as_str) == Some("agents")) {
        out(AGENTS.trim_end());
        return Ok(0);
    }
    if o.help || matches!(o.cmd.as_str(), "help" | "--help" | "-h") {
        out(HELP.trim_end());
        return Ok(0);
    }
    match o.cmd.as_str() {
        "serve" if o.status => cmd_status(&o),
        "serve" if o.stop => cmd_stop(&o),
        "serve" => cmd_serve(&o, args),
        "status" => cmd_status(&o),
        "stop" => cmd_stop(&o),
        "preview" => cmd_preview(&o, args),
        "setup" => cmd_setup(&o),
        "uninstall" | "clean" => cmd_uninstall(&o),
        "changes" => {
            let mut o2 = o.clone();
            o2.changes = true;
            if o2.pos.is_empty() {
                o2.pos.push(".".into());
            }
            cmd_preview(&o2, args)
        }
        other => Err(CliErr::Usage(format!("unknown command '{other}'"))),
    }
}

// ---------------------------------------------------------------- git setup / uninstall

/// Ask a yes/no question on the console; None when there is no interactive console (agents, pipes).
pub fn ask(question: &str, default_yes: bool) -> Option<bool> {
    use std::io::{BufRead, IsTerminal};
    if !std::io::stderr().is_terminal() {
        return None;
    }
    #[cfg(windows)]
    let input = std::fs::OpenOptions::new().read(true).write(true).open("CONIN$").ok()?;
    #[cfg(not(windows))]
    let input = {
        if !std::io::stdin().is_terminal() {
            return None;
        }
        std::fs::File::open("/dev/tty").ok()?
    };
    eprint!("{question} [{}] ", if default_yes { "Y/n" } else { "y/N" });
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    std::io::BufReader::new(input).read_line(&mut line).ok()?;
    let a = line.trim().to_lowercase();
    Some(if a.is_empty() { default_yes } else { a == "y" || a == "yes" })
}

fn say(m: &str) {
    eprintln!("{m}");
}

fn cmd_setup(o: &Opts) -> Result<i32, CliErr> {
    if o.pos.first().map(String::as_str) != Some("git") || o.pos.len() != 1 {
        return Err(CliErr::Usage("usage: nib setup git [--winget | --status]".into()));
    }
    if o.status {
        out(&format!("git: {}", crate::gitbin::describe()));
        return Ok(if crate::gitbin::find().is_some() { 0 } else { 1 });
    }
    if !o.winget {
        if let Some(g) = crate::gitbin::find() {
            out(&format!("git is already available: {} ({})", g.display(), crate::gitbin::version_of(&g).unwrap_or_else(|e| e)));
            return Ok(0);
        }
    }
    let g = crate::gitbin::install(&sys::data_dir(), o.winget, &say)?;
    out(&format!("git: {}", g.display()));
    Ok(0)
}

/// When git is missing: offer to get it (interactive console only). Err for commands that cannot work without it.
fn ensure_git(o: &Opts, needed: bool) -> Result<(), CliErr> {
    if crate::gitbin::find().is_some() {
        return Ok(());
    }
    let q = format!("Git is not installed. Download portable Git ({} MB) next to nib.exe?", crate::gitbin::download_mb());
    if !o.json && ask(&q, true) == Some(true) {
        return crate::gitbin::install(&sys::data_dir(), false, &say).map(|_| ()).map_err(CliErr::Fail);
    }
    if needed {
        return Err(CliErr::Fail(crate::gitbin::MISSING_HINT.into()));
    }
    eprintln!("note: {} (git features are off until then)", crate::gitbin::MISSING_HINT);
    Ok(())
}

fn cmd_uninstall(o: &Opts) -> Result<i32, CliErr> {
    if !o.yes {
        match ask("Delete every file Nib created or downloaded (settings, logs, portable git) and stop its servers?", false) {
            Some(true) => {}
            Some(false) => {
                out("nothing deleted");
                return Ok(1);
            }
            None => return Err(CliErr::Usage("add --yes to confirm (no interactive console)".into())),
        }
    }
    let (lines, ok) = crate::cleanup::remove_all();
    for l in &lines {
        out(l);
    }
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
    out(&format!("Done. Only the program itself is left: delete {exe} to finish."));
    Ok(if ok { 0 } else { 1 })
}

// ---------------------------------------------------------------- state files

#[derive(Debug, Clone)]
pub struct StateInfo {
    pub path: PathBuf,
    pub pid: u32,
    pub port: u16,
    pub addr: String,
    pub host: String,
    pub token: String,
    pub roots: Vec<PathBuf>,
    pub started: u64,
    pub expires: Option<u64>,
    pub edit: bool,
    /// Write mode without an arm code (Tailscale servers).
    pub no_arm: bool,
    pub urls: Vec<String>,
    /// Random per-run identity returned by /health; proves a port still belongs to *our* server.
    pub instance: String,
}

impl StateInfo {
    fn from_json(path: PathBuf, v: &Value) -> Option<StateInfo> {
        Some(StateInfo {
            path,
            pid: v.get("pid")?.as_u64()? as u32,
            port: v.get("port")?.as_u64()? as u16,
            addr: v.get("addr")?.as_str()?.to_string(),
            host: v.get("host")?.as_str()?.to_string(),
            token: v.get("token")?.as_str()?.to_string(),
            roots: v.get("roots")?.as_array()?.iter().filter_map(|r| r.as_str().map(PathBuf::from)).collect(),
            started: v.get("started").and_then(|s| s.as_u64()).unwrap_or(0),
            expires: v.get("expires").and_then(|s| s.as_u64()),
            edit: v.get("edit").and_then(|s| s.as_bool()).unwrap_or(false),
            no_arm: v.get("noArm").and_then(|s| s.as_bool()).unwrap_or(false),
            urls: v.get("urls").and_then(|u| u.as_array()).map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect()).unwrap_or_default(),
            instance: v.get("instance").and_then(|s| s.as_str()).unwrap_or("").to_string(),
        })
    }

    pub fn connect_addr(&self) -> SocketAddr {
        let ip: IpAddr = self.addr.parse().unwrap_or(IpAddr::from([127, 0, 0, 1]));
        let ip = if ip.is_unspecified() {
            if ip.is_ipv4() {
                IpAddr::from([127, 0, 0, 1])
            } else {
                IpAddr::from([0, 0, 0, 0, 0, 0, 0, 1])
            }
        } else {
            ip
        };
        SocketAddr::new(ip, self.port)
    }

    fn host_header(&self) -> String {
        let a = self.connect_addr();
        match a.ip() {
            IpAddr::V6(v) => format!("[{v}]:{}", a.port()),
            IpAddr::V4(v) => format!("{v}:{}", a.port()),
        }
    }

    fn health_ok(&self) -> bool {
        match http::client_request(self.connect_addr(), "GET", "/health", &self.host_header(), None, None, Duration::from_secs(2)) {
            Ok((200, body)) => {
                let inst = serde_json::from_str::<Value>(&body).ok().and_then(|v| v.get("instance").and_then(|i| i.as_str().map(String::from)));
                !self.instance.is_empty() && inst.map(|i| sec::ct_eq(i.as_bytes(), self.instance.as_bytes())).unwrap_or(false)
            }
            _ => false,
        }
    }

    fn base_url(&self) -> String {
        if self.host.contains(':') {
            format!("http://[{}]:{}", self.host, self.port)
        } else {
            format!("http://{}:{}", self.host, self.port)
        }
    }

    fn url(&self) -> String {
        format!("{}/?t={}", self.base_url(), self.token)
    }

    /// The arm code of an edit server, read from its owner-only file (None when unreadable).
    fn arm_code(&self) -> Option<String> {
        let dir = self.path.parent()?;
        let t = std::fs::read_to_string(crate::edit::code_file(dir, self.port)).ok()?;
        Some(t.trim().to_string()).filter(|c| !c.is_empty())
    }
}

pub fn state_file(dir: &Path, port: u16) -> PathBuf {
    dir.join(format!("server-{port}.json"))
}

/// Live servers (pid alive). Stale files (dead pid) are deleted. Never matches processes by name.
pub fn live_servers(dir: &Path, check_health: bool) -> Vec<StateInfo> {
    let mut v = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return v };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !(name.starts_with("server-") && name.ends_with(".json")) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
        let Some(info) = serde_json::from_str::<Value>(&text).ok().and_then(|j| StateInfo::from_json(e.path(), &j)) else { continue };
        if !sys::pid_alive(info.pid) {
            let _ = std::fs::remove_file(&info.path);
            let _ = std::fs::remove_file(crate::edit::code_file(dir, info.port));
            continue;
        }
        if check_health && !info.health_ok() {
            continue;
        }
        v.push(info);
    }
    v.sort_by_key(|i| i.port);
    v
}

// ---------------------------------------------------------------- address detection

fn run_timeout(program: &str, args: &[&str], timeout: Duration) -> Result<(i32, String), std::io::Error> {
    let mut cmd = Command::new(program);
    cmd.args(args).env_remove("NIB_WEB_TOKEN").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    sys::no_window(&mut cmd);
    let mut child = cmd.spawn()?;
    let mut so = child.stdout.take().ok_or_else(|| std::io::Error::other("no stdout"))?;
    let t = std::thread::spawn(move || {
        let mut s = Vec::new();
        let _ = (&mut so).take(4 * 1024 * 1024).read_to_end(&mut s);
        String::from_utf8_lossy(&s).into_owned()
    });
    let start = Instant::now();
    let code = loop {
        if let Some(st) = child.try_wait()? {
            break st.code().unwrap_or(-1);
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "timed out"));
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    Ok((code, t.join().unwrap_or_default()))
}

/// `tailscale <args>` parsed as JSON (None on any error or a non-zero exit).
pub(crate) fn tailscale_json(args: &[&str]) -> Option<Value> {
    for c in ["tailscale", r"C:\Program Files\Tailscale\tailscale.exe", "/usr/bin/tailscale", "/usr/local/bin/tailscale", "/Applications/Tailscale.app/Contents/MacOS/Tailscale"] {
        match run_timeout(c, args, Duration::from_secs(5)) {
            Ok((0, t)) => return serde_json::from_str(&t).ok(),
            Ok(_) => return None,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        }
    }
    None
}

/// IPv4 address and MagicDNS name of this machine on the tailnet.
pub fn tailscale_info() -> Result<(Ipv4Addr, Option<String>), String> {
    let candidates = ["tailscale", r"C:\Program Files\Tailscale\tailscale.exe"];
    let mut found = None;
    for c in candidates {
        match run_timeout(c, &["ip", "-4"], Duration::from_secs(5)) {
            Ok(r) => {
                found = Some((c, r));
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("tailscale did not answer: {e}")),
        }
    }
    let Some((exe, (code, text))) = found else { return Err("tailscale is not installed (command 'tailscale' not found)".into()) };
    let ip: Option<Ipv4Addr> = text.lines().find_map(|l| l.trim().parse().ok());
    let Some(ip) = ip.filter(|_| code == 0) else { return Err("tailscale is not running or not logged in (no IPv4 address from 'tailscale ip -4')".into()) };
    let name = run_timeout(exe, &["status", "--json"], Duration::from_secs(5))
        .ok()
        .and_then(|(c, t)| if c == 0 { serde_json::from_str::<Value>(&t).ok() } else { None })
        .and_then(|j| j.get("Self")?.get("DNSName")?.as_str().map(|s| s.trim_end_matches('.').to_ascii_lowercase()))
        .filter(|s| !s.is_empty());
    Ok((ip, name))
}

/// Non-loopback IPv4 addresses of this machine (best effort: outbound-route address + ipconfig / hostname -I).
pub fn lan_ips() -> Vec<Ipv4Addr> {
    let mut v: Vec<Ipv4Addr> = Vec::new();
    if let Ok(s) = std::net::UdpSocket::bind("0.0.0.0:0") {
        // connect() on UDP only selects the route; nothing is sent
        if s.connect("192.0.2.1:9").is_ok() {
            if let Ok(SocketAddr::V4(a)) = s.local_addr() {
                v.push(*a.ip());
            }
        }
    }
    #[cfg(windows)]
    if let Ok((_, t)) = run_timeout("ipconfig", &[], Duration::from_secs(5)) {
        for l in t.lines().filter(|l| l.contains("IPv4")) {
            if let Some(ip) = l.rsplit(':').next().and_then(|x| x.trim().parse::<Ipv4Addr>().ok()) {
                v.push(ip);
            }
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    if let Ok((_, t)) = run_timeout("hostname", &["-I"], Duration::from_secs(5)) {
        v.extend(t.split_whitespace().filter_map(|x| x.parse::<Ipv4Addr>().ok()));
    }
    v.retain(|ip| !ip.is_loopback() && !ip.is_unspecified());
    v.sort();
    v.dedup();
    v
}

pub fn machine_name() -> Option<String> {
    std::env::var("COMPUTERNAME").ok().or_else(|| std::env::var("HOSTNAME").ok()).map(|s| s.to_ascii_lowercase()).filter(|s| !s.is_empty() && s.len() < 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_'))
}

// ---------------------------------------------------------------- serve

pub struct Launched {
    pub running: Running,
    pub state_path: PathBuf,
    pub dir_created: Option<PathBuf>,
    pub info: Value,
    pub urls: Vec<String>,
}

fn fmt_host(ip: &str) -> String {
    if ip.contains(':') {
        format!("[{ip}]")
    } else {
        ip.to_string()
    }
}

/// Resolve bind address and Host allow-list from the options, start the server, write the state file.
pub fn launch(o: &Opts, token: String) -> Result<Launched, String> {
    let roots: Vec<PathBuf> = if o.pos.is_empty() { vec![std::env::current_dir().map_err(|e| e.to_string())?] } else { o.pos.iter().map(PathBuf::from).collect() };
    let mut cfg = Config::new(roots, token);
    cfg.port = o.port;
    cfg.allow_secrets = o.allow_secrets;
    cfg.trust_git = o.trust_git;
    cfg.allow_edit = o.allow_edit;
    cfg.edit_no_arm = o.tailscale;
    cfg.state_dir = Some(sys::data_dir());
    cfg.idle = o.idle;
    cfg.log = o.log.clone();
    cfg.quiet = false;
    if let Some(t) = o.ttl {
        cfg.ttl = t;
    }
    let mut hosts: Vec<String> = vec![];
    let mut primary = "127.0.0.1".to_string();
    let mut extra_urls: Vec<String> = vec![];
    if o.tailscale {
        let (ip, name) = tailscale_info()?;
        cfg.bind = IpAddr::V4(ip);
        hosts.push(ip.to_string());
        primary = ip.to_string();
        if let Some(n) = name {
            hosts.push(n.clone());
            extra_urls.push(n);
        }
    } else if o.lan || o.addr.map(|a| a.is_unspecified()).unwrap_or(false) {
        cfg.bind = o.addr.unwrap_or(IpAddr::from([0, 0, 0, 0]));
        let ips = lan_ips();
        hosts.extend(ips.iter().map(|i| i.to_string()));
        if let Some(n) = machine_name() {
            hosts.push(n);
        }
        if let Some(first) = ips.first() {
            primary = first.to_string();
        }
        extra_urls.extend(ips.iter().skip(1).map(|i| i.to_string()));
    } else if let Some(a) = o.addr {
        cfg.bind = a;
        hosts.push(a.to_string());
        primary = a.to_string();
    }
    cfg.extra_hosts = hosts;
    let running = server::start(cfg).map_err(|e| e.to_string())?;
    let port = running.addr.port();
    let token = running.state.token.clone();
    let mk = |h: &str| format!("http://{}:{port}/?t={token}", fmt_host(h));
    let url = mk(&primary);
    let mut urls = vec![url.clone()];
    urls.extend(extra_urls.iter().map(|h| mk(h)));
    let expires = running.state.deadline.map(|d| sys::now_secs() + d.saturating_duration_since(Instant::now()).as_secs());
    let roots: Vec<String> = running.state.roots.iter().map(|r| r.path.to_string_lossy().into_owned()).collect();
    let pid = std::process::id();
    let edit_on = running.state.edit.enabled;
    let no_arm = running.state.edit.no_arm;
    let mut info = json!({ "url": url, "urls": urls, "addr": running.addr.ip().to_string(), "port": port, "token": token, "pid": pid, "roots": roots, "readonly": !edit_on, "edit": edit_on, "noArm": no_arm, "expires": expires });
    if edit_on {
        info["armCode"] = json!(running.state.edit.arm_code()); // console only: never in an HTTP response or the token state file
    }
    let state = json!({ "pid": pid, "port": port, "addr": running.addr.ip().to_string(), "host": primary, "token": token, "roots": roots, "started": sys::now_secs(), "expires": expires, "urls": urls, "instance": running.state.instance, "version": env!("CARGO_PKG_VERSION"), "edit": edit_on, "noArm": no_arm });
    let dir = sys::data_dir();
    let created = if dir.exists() {
        None
    } else {
        std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        Some(dir.clone())
    };
    let sp = state_file(&dir, port);
    // The state file holds the bearer token: create it empty, lock the ACL to the current user, only then
    // write the secret. If the ACL cannot be restricted we refuse to store the token (fail closed).
    let wfail = |e: String| format!("cannot write state file {}: {e}", sp.display());
    std::fs::write(&sp, b"").map_err(|e| wfail(e.to_string()))?;
    if let Err(e) = sys::restrict_to_current_user(&sp) {
        let _ = std::fs::remove_file(&sp);
        return Err(wfail(format!("cannot restrict permissions: {e}")));
    }
    std::fs::write(&sp, serde_json::to_vec_pretty(&state).unwrap_or_default()).map_err(|e| wfail(e.to_string()))?;
    Ok(Launched { running, state_path: sp, dir_created: created, info, urls })
}

/// The agent-facing line announcing write mode.
fn edit_line(info: &Value) -> String {
    let exp = match info["expires"].as_u64() {
        Some(e) => format!("server expires at unix {e}"),
        None => "server never expires".to_string(),
    };
    let code = info["armCode"].as_str().unwrap_or("(see arm-code-<port>.txt in the state folder)");
    if info["noArm"] == true {
        return format!("EDIT ENABLED - your own Tailscale devices need no code (30 min idle / 8 h max per browser session); any other device: arm code {code}; {exp}. Use --read-only for a view-only link");
    }
    format!("EDIT ENABLED - arm code: {code} (enter it in the browser to arm; expires after 15 min idle / 60 min max per browser session; {exp})")
}

fn print_info(o: &Opts, info: &Value, urls: &[String]) {
    if o.json {
        out(&info.to_string());
    } else {
        let mut s = format!("url: {}", urls[0]);
        for u in &urls[1..] {
            s.push_str(&format!("\nalt-url: {u}"));
        }
        s.push_str(&format!("\npid: {}", info["pid"]));
        if info["edit"] == true {
            s.push_str(&format!("\n{}", edit_line(info)));
        }
        out(&s);
    }
}

fn warnings(o: &Opts, l_urls: &[String]) {
    if o.allow_edit && !o.tailscale && o.addr.map(crate::edit::is_tailnet_range).unwrap_or(false) {
        eprintln!("warning: write mode accepts the whole 100.64.0.0/10 range as 'Tailscale'; any other carrier-grade-NAT or VPN network matches too. --tailscale takes the address from 'tailscale ip' and is the verified way.");
    }
    if o.lan {
        eprintln!("warning: --lan serves plain HTTP; anyone on the network can sniff the token. Prefer --tailscale or a trusted network.");
    } else if o.addr.map(|a| !a.is_loopback()).unwrap_or(false) {
        eprintln!("warning: bound to a non-loopback address over plain HTTP; the token can be sniffed on untrusted networks.");
    }
    let _ = l_urls;
}

fn cmd_serve(o: &Opts, raw: &[String]) -> Result<i32, CliErr> {
    // validate roots early (clear error before spawning)
    for p in &o.pos {
        if !Path::new(p).is_dir() {
            return Err(CliErr::Fail(format!("not a folder: {p}")));
        }
    }
    ensure_git(o, false)?;
    let env_token = std::env::var("NIB_WEB_TOKEN").ok().filter(|t| valid_token(t));
    std::env::remove_var("NIB_WEB_TOKEN"); // never inherited by git/tailscale/browser children
    let token = match (&o.token, env_token) {
        (Some(t), _) => t.clone(),
        (None, Some(t)) => t,
        (None, None) => sys::random_hex(16)?,
    };
    if o.background {
        let (info, urls) = spawn_background(raw, &token, o)?;
        warnings(o, &urls);
        print_info(o, &info, &urls);
        return Ok(0);
    }
    sys::install_ctrl_c();
    let l = launch(o, token)?;
    warnings(o, &l.urls);
    print_info(o, &l.info, &l.urls);
    let sp = l.state_path.clone();
    let created = l.dir_created.clone();
    let reason = l.running.wait();
    let _ = std::fs::remove_file(&sp);
    if let Some(d) = created {
        let _ = std::fs::remove_dir(d); // only succeeds when empty
    }
    eprintln!("server stopped ({reason})");
    Ok(0)
}

/// Re-exec this binary detached (no console window, no inherited handles) and wait for its state file.
fn spawn_background(raw: &[String], token: &str, o: &Opts) -> Result<(Value, Vec<String>), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut args: Vec<String> = Vec::new();
    let mut skip = false;
    for a in raw {
        if skip {
            skip = false;
            continue;
        }
        match a.as_str() {
            "--background" | "--json" => {}
            "--token" => skip = true,
            x if x.starts_with("--token=") => {}
            _ => args.push(a.clone()),
        }
    }
    let mut cmd = Command::new(exe);
    cmd.args(&args).env("NIB_WEB_TOKEN", token).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    sys::detached(&mut cmd);
    sys::make_stdio_non_inheritable();
    let mut child = cmd.spawn().map_err(|e| format!("cannot start background server: {e}"))?;
    let dir = sys::data_dir();
    let start = Instant::now();
    loop {
        for s in live_servers(&dir, false) {
            if sec::ct_eq(s.token.as_bytes(), token.as_bytes()) && s.health_ok() {
                let urls = if s.urls.is_empty() { vec![s.url()] } else { s.urls.clone() };
                let mut info = json!({ "url": urls[0], "urls": urls, "addr": s.addr, "port": s.port, "token": s.token, "pid": s.pid, "roots": s.roots.iter().map(|r| r.to_string_lossy().into_owned()).collect::<Vec<_>>(), "readonly": !s.edit, "edit": s.edit, "noArm": s.no_arm, "expires": s.expires });
                if s.edit {
                    if let Some(c) = s.arm_code() {
                        info["armCode"] = json!(c);
                    }
                }
                return Ok((info, urls));
            }
        }
        if let Ok(Some(st)) = child.try_wait() {
            return Err(format!("background server exited early (code {}); run 'nib serve' in the foreground to see the error", st.code().unwrap_or(-1)));
        }
        if start.elapsed() > Duration::from_secs(20) {
            let _ = o;
            return Err("background server did not become ready within 20 s".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

// ---------------------------------------------------------------- status / stop

fn cmd_status(o: &Opts) -> Result<i32, CliErr> {
    let list = live_servers(&sys::data_dir(), true);
    if o.json {
        let arr: Vec<Value> = list
            .iter()
            .map(|s| json!({ "pid": s.pid, "port": s.port, "addr": s.addr, "token": s.token, "url": s.url(), "urls": s.urls, "roots": s.roots.iter().map(|r| r.to_string_lossy().into_owned()).collect::<Vec<_>>(), "started": s.started, "expires": s.expires, "edit": s.edit, "noArm": s.no_arm, "armCode": if s.edit { s.arm_code() } else { None } }))
            .collect();
        out(&Value::Array(arr).to_string());
    } else if list.is_empty() {
        out("no running servers");
    } else {
        for s in &list {
            let mode = if s.edit && s.no_arm {
                format!("EDIT ENABLED - own Tailscale devices: no code; others: arm code {}", s.arm_code().unwrap_or_else(|| "(unavailable)".into()))
            } else if s.edit { format!("EDIT ENABLED - arm code: {}", s.arm_code().unwrap_or_else(|| "(unavailable)".into())) } else { "read-only".to_string() };
            out(&format!("port: {}  pid: {}  addr: {}  mode: {}\nurl: {}\nroots: {}", s.port, s.pid, s.addr, mode, s.url(), s.roots.iter().map(|r| r.to_string_lossy().into_owned()).collect::<Vec<_>>().join("; ")));
        }
    }
    Ok(0)
}

fn cmd_stop(o: &Opts) -> Result<i32, CliErr> {
    let all = live_servers(&sys::data_dir(), false);
    let targets: Vec<&StateInfo> = all.iter().filter(|s| !o.port_given || s.port == o.port).collect();
    if targets.is_empty() {
        if o.port_given {
            return Err(CliErr::Fail(format!("no running server on port {}", o.port)));
        }
        out("no running servers");
        return Ok(0);
    }
    let mut failed = false;
    for line in stop_servers(&targets) {
        match line {
            Ok(m) => out(&m),
            Err(m) => {
                failed = true;
                eprintln!("error: {m}");
            }
        }
    }
    Ok(if failed { 1 } else { 0 })
}

/// Every live server whose state file is in `dir` (used by `uninstall`): one line per server.
pub(crate) fn stop_all_in(dir: &Path) -> Vec<Result<String, String>> {
    let all = live_servers(dir, false);
    stop_servers(&all.iter().collect::<Vec<_>>())
}

fn stop_servers(targets: &[&StateInfo]) -> Vec<Result<String, String>> {
    let mut lines = vec![];
    for s in targets.iter().copied() {
        let r = http::client_request(s.connect_addr(), "POST", "/api/shutdown", &s.host_header(), Some(&s.token), Some("{}"), Duration::from_secs(5));
        let accepted = matches!(r, Ok((200, _)));
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(8) && sys::pid_alive(s.pid) {
            std::thread::sleep(Duration::from_millis(50));
        }
        if !sys::pid_alive(s.pid) {
            let _ = std::fs::remove_file(&s.path);
            lines.push(Ok(format!("stopped: port {}", s.port)));
        } else {
            lines.push(Err(format!("server on port {} did not stop ({})", s.port, if accepted { "still shutting down" } else { "shutdown request refused" })));
        }
    }
    lines
}

// ---------------------------------------------------------------- preview / changes

fn git_top_of(dir: &Path, trust: bool) -> Option<PathBuf> {
    let o = crate::gitx::run(dir, if trust { Some(dir) } else { None }, &["rev-parse", "--show-toplevel"], Duration::from_secs(10), 4096).ok()?;
    if o.code != 0 {
        return None;
    }
    sec::canonical(Path::new(String::from_utf8_lossy(&o.stdout).trim())).ok()
}

pub fn deep_link(base: &str, token: &str, root_id: &str, rel: &str, view: &str, line: Option<u32>) -> String {
    let frag = match view {
        "changes" => format!("#/changes/{root_id}"),
        "diff" => format!("#/diff/{root_id}/{}", http::pct_encode(rel)),
        "tree" => format!("#/tree/{root_id}/{}", http::pct_encode(rel)),
        _ => format!("#/file/{root_id}/{}{}", http::pct_encode(rel), line.map(|l| format!("?line={l}")).unwrap_or_default()),
    };
    format!("{base}/?t={token}{frag}")
}

fn open_in_browser(url: &str) {
    // only ever called with an http URL built here; passed as a single argument, never through a shell
    if !url.starts_with("http://") {
        return;
    }
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("rundll32.exe");
        c.arg("url.dll,FileProtocolHandler").arg(url);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg(url);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(url);
        c
    };
    cmd.env_remove("NIB_WEB_TOKEN").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    sys::no_window(&mut cmd);
    let _ = cmd.spawn();
}

fn cmd_preview(o: &Opts, raw: &[String]) -> Result<i32, CliErr> {
    if o.pos.len() != 1 {
        return Err(CliErr::Usage(format!("{} needs exactly one PATH", o.cmd)));
    }
    ensure_git(o, o.diff || o.changes)?;
    let given = Path::new(&o.pos[0]);
    // the file itself may be gone for --diff; then use its folder
    let target = match sec::canonical(given) {
        Ok(t) => t,
        Err(_) if o.diff => {
            let parent = given.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
            let name = given.file_name().ok_or_else(|| CliErr::Fail(format!("not found: {}", given.display())))?;
            sec::canonical(parent).map_err(|_| CliErr::Fail(format!("not found: {}", given.display())))?.join(name)
        }
        Err(_) => return Err(CliErr::Fail(format!("not found: {}", given.display()))),
    };
    let is_dir = target.is_dir();
    let dir = if is_dir { target.clone() } else { target.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| target.clone()) };
    let top = git_top_of(&dir, o.trust_git);
    if o.changes && top.is_none() {
        return Err(CliErr::Fail(format!("{} is not inside a git repository (or git is unavailable / owned by another user: try --trust-git)", dir.display())));
    }
    let view = if o.changes {
        "changes"
    } else if o.diff {
        "diff"
    } else if is_dir {
        "tree"
    } else {
        "file"
    };
    let state_dir = sys::data_dir();
    // reuse a live server covering the target (unless the caller asked for specific network flags)
    let mut reuse: Option<(StateInfo, usize, PathBuf)> = None;
    if !o.net_flags_given() {
        'find: for s in live_servers(&state_dir, true) {
            for (i, r) in s.roots.iter().enumerate() {
                if target.starts_with(r) && (view != "changes" || top.as_ref().map(|t| r.starts_with(t)).unwrap_or(false)) {
                    reuse = Some((s.clone(), i, r.clone()));
                    break 'find;
                }
            }
        }
    }
    let (info, idx, root) = match reuse {
        Some(x) => x,
        None => {
            let root = top.clone().filter(|t| target.starts_with(t)).unwrap_or(dir.clone());
            let mut so = o.clone();
            so.pos = vec![root.to_string_lossy().into_owned()];
            so.background = true;
            so.cmd = "serve".into();
            let token = match &o.token {
                Some(t) => t.clone(),
                None => sys::random_hex(16)?,
            };
            // forward only serve options (not preview-specific ones)
            let mut fwd: Vec<String> = vec!["serve".into(), root.to_string_lossy().into_owned()];
            if let Some(a) = o.addr {
                fwd.extend(["--addr".into(), a.to_string()]);
            }
            if o.port_given {
                fwd.extend(["--port".into(), o.port.to_string()]);
            }
            for (on, f) in [(o.lan, "--lan"), (o.tailscale, "--tailscale"), (o.allow_secrets, "--allow-secrets-files"), (o.trust_git, "--trust-git"), (o.edit_flag, "--allow-edit"), (!o.allow_edit, "--read-only")] {
                if on {
                    fwd.push(f.into());
                }
            }
            if let Some(t) = o.ttl {
                fwd.extend(["--ttl".into(), t.map(|d| format!("{}s", d.as_secs())).unwrap_or_else(|| "0".into())]);
            }
            if let Some(i) = o.idle {
                fwd.extend(["--idle-timeout".into(), format!("{}s", i.as_secs())]);
            }
            if let Some(l) = &o.log {
                fwd.extend(["--log".into(), l.to_string_lossy().into_owned()]);
            }
            let _ = raw;
            let (_, urls) = spawn_background(&fwd, &token, &so)?;
            warnings(o, &urls);
            let s = live_servers(&state_dir, false).into_iter().find(|s| sec::ct_eq(s.token.as_bytes(), token.as_bytes())).ok_or_else(|| CliErr::Fail("server state file not found".into()))?;
            let r = s.roots.first().cloned().unwrap_or(root);
            (s, 0, r)
        }
    };
    let rel = sec::rel_string(target.strip_prefix(&root).unwrap_or(Path::new("")));
    if sec::blocked_rel(&rel, o.allow_secrets) && view != "changes" {
        return Err(CliErr::Fail("that path is hidden by the secrets policy (use --allow-secrets-files when starting the server)".into()));
    }
    let root_id = format!("r{idx}");
    let base = info.base_url();
    let local = deep_link(&base, &info.token, &root_id, &rel, view, o.line);
    // register as recent (best effort); the server rebuilds the URL from the Host header we send
    let body = json!({ "root": root_id, "path": rel, "view": if view == "tree" { "file" } else { view }, "line": o.line }).to_string();
    let url = match http::client_request(info.connect_addr(), "POST", "/api/preview/open", &info.host_header(), Some(&info.token), Some(&body), Duration::from_secs(5)) {
        Ok((200, b)) => serde_json::from_str::<Value>(&b).ok().and_then(|v| v["url"].as_str().map(String::from)).map(|u| u.replacen(&info.host_header(), &format!("{}:{}", fmt_host(&info.host), info.port), 1)).unwrap_or(local),
        _ => local,
    };
    if o.json {
        out(&json!({ "url": url, "root": root.to_string_lossy(), "path": rel, "view": view, "port": info.port, "pid": info.pid }).to_string());
    } else {
        out(&url);
    }
    if o.open_browser {
        open_in_browser(&url);
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("8h").unwrap(), Some(Duration::from_secs(8 * 3600)));
        assert_eq!(parse_duration("30m").unwrap(), Some(Duration::from_secs(1800)));
        assert_eq!(parse_duration("0").unwrap(), None);
        assert_eq!(parse_duration("45").unwrap(), Some(Duration::from_secs(45)));
        assert_eq!(parse_duration("2d").unwrap(), Some(Duration::from_secs(172800)));
        assert!(parse_duration("abc").is_err());
        assert!(parse_duration("").is_err());
        assert!(parse_duration("-1h").is_err());
    }

    #[test]
    fn parse_serve_flags() {
        let o = parse_args(&a(&["serve", "C:/x", "D:/y", "--port", "8080", "--lan", "--ttl=2h", "--json", "--background", "--allow-secrets-files"])).unwrap();
        assert_eq!(o.cmd, "serve");
        assert_eq!(o.pos, vec!["C:/x", "D:/y"]);
        assert_eq!(o.port, 8080);
        assert!(o.lan && o.json && o.background && o.allow_secrets);
        assert_eq!(o.ttl, Some(Some(Duration::from_secs(7200))));
        let o = parse_args(&a(&["preview", "f.rs", "--line", "12", "--diff", "--open-browser"])).unwrap();
        assert_eq!((o.line, o.diff, o.open_browser), (Some(12), true, true));
        let o = parse_args(&a(&["serve", "--addr", "[::1]"])).unwrap();
        assert!(o.addr.unwrap().is_loopback());
    }

    #[test]
    fn parse_rejects() {
        assert!(parse_args(&a(&["serve", "--lan", "--tailscale"])).is_err());
        assert!(parse_args(&a(&["serve", "--addr", "1.2.3.4", "--lan"])).is_err());
        assert!(parse_args(&a(&["serve", "--bogus"])).is_err());
        assert!(parse_args(&a(&["serve", "--port"])).is_err());
        assert!(parse_args(&a(&["serve", "--port", "70000"])).is_err());
        assert!(parse_args(&a(&["serve", "--token", "short"])).is_err());
        assert!(parse_args(&a(&["serve", "--token", "has space has space!!"])).is_err());
        assert!(parse_args(&a(&["preview", "x", "--diff", "--changes"])).is_err());
        assert!(parse_args(&a(&["serve", "--addr", "nonsense"])).is_err());
        assert!(valid_token("abcDEF0123456789_-xyz"));
    }

    #[test]
    fn links() {
        let u = deep_link("http://127.0.0.1:1", "T", "r0", "a b/é.rs", "file", Some(7));
        assert_eq!(u, "http://127.0.0.1:1/?t=T#/file/r0/a%20b/%C3%A9.rs?line=7");
        assert_eq!(deep_link("http://h:1", "T", "r1", "", "changes", None), "http://h:1/?t=T#/changes/r1");
        assert_eq!(deep_link("http://h:1", "T", "r0", "x.rs", "diff", None), "http://h:1/?t=T#/diff/r0/x.rs");
    }

    #[test]
    fn state_files_stale_and_live() {
        let dir = std::env::temp_dir().join(format!("nibweb-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mk = |port: u16, pid: u32| {
            let v = json!({ "pid": pid, "port": port, "addr": "127.0.0.1", "host": "127.0.0.1", "token": "t".repeat(32), "roots": ["C:/x"], "started": 1, "expires": null, "urls": [] });
            std::fs::write(state_file(&dir, port), v.to_string()).unwrap();
        };
        mk(5001, std::process::id());
        mk(5002, 0x7fff_fff0); // surely dead
        std::fs::write(dir.join("server-9.json"), "garbage").unwrap();
        std::fs::write(dir.join("other.json"), "{}").unwrap();
        let l = live_servers(&dir, false);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].port, 5001);
        assert!(!state_file(&dir, 5002).exists(), "stale state file removed");
        assert!(state_file(&dir, 5001).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
