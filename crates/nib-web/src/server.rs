//! Server lifecycle, authentication, request routing.
use crate::api;
use crate::edit;
use crate::frames;
use crate::http::{self, Request, Response};
use crate::sec::{self, ApiErr, Lockout, Root};
use crate::sys;
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const MAX_CONNS: usize = 32;
/// Simultaneous connections per client (IPv6 grouped by /64); loopback gets more (local tools, the UI itself).
pub const MAX_CONNS_PER_IP: usize = 4;
pub const MAX_CONNS_LOOPBACK: usize = 16;
const MAX_SESSIONS: usize = 256;

pub const CSP: &str = "default-src 'self'; img-src 'self' data:; style-src 'self'; script-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

pub struct Config {
    pub roots: Vec<PathBuf>,
    pub bind: IpAddr,
    pub port: u16,
    pub token: String,
    pub ttl: Option<Duration>,
    pub idle: Option<Duration>,
    pub allow_secrets: bool,
    pub trust_git: bool,
    pub extra_hosts: Vec<String>,
    pub log: Option<PathBuf>,
    pub quiet: bool,
    pub max_conns_per_ip: usize,
    pub max_conns_loopback: usize,
    pub cap_ttl: Duration,
    /// Opt-in write mode (loopback / Tailscale binds only); needs `state_dir` for the audit log.
    pub allow_edit: bool,
    /// The owner's own Tailscale devices write without the arm code (see `Edit::no_arm`); honoured only for a Tailscale
    /// (non-loopback 100.64/10, fd7a:115c:a1e0::/48) bind.
    pub edit_no_arm: bool,
    /// Replace the owner-device check (tests). None: `tailscale whois`.
    pub owner_check: Option<edit::OwnerCheck>,
    pub state_dir: Option<PathBuf>,
}

impl Config {
    pub fn new(roots: Vec<PathBuf>, token: String) -> Self {
        Config {
            roots,
            bind: IpAddr::from([127, 0, 0, 1]),
            port: 0,
            token,
            ttl: Some(Duration::from_secs(8 * 3600)),
            idle: None,
            allow_secrets: false,
            trust_git: false,
            extra_hosts: vec![],
            log: None,
            quiet: true,
            max_conns_per_ip: MAX_CONNS_PER_IP,
            max_conns_loopback: MAX_CONNS_LOOPBACK,
            cap_ttl: frames::CAP_TTL,
            allow_edit: false,
            edit_no_arm: false,
            owner_check: None,
            state_dir: None,
        }
    }
}

#[derive(Clone)]
pub struct Recent {
    pub root: String,
    pub path: String,
    pub kind: String,
    pub at: u64,
}

pub struct State {
    pub roots: Vec<Root>,
    pub token: String,
    pub allow_secrets: bool,
    pub trust_git: bool,
    pub hosts: Vec<String>,
    pub port: u16,
    pub deadline: Option<Instant>,
    pub idle: Option<Duration>,
    pub last_activity: Mutex<Instant>,
    pub sessions: Mutex<Vec<(String, Instant)>>,
    pub lockout: Mutex<Lockout>,
    pub recents: Mutex<VecDeque<Recent>>,
    pub shutdown: AtomicBool,
    pub conns: AtomicUsize,
    pub per_ip: Mutex<HashMap<IpAddr, usize>>,
    pub ip_cap: usize,
    pub loopback_cap: usize,
    /// Random per-run identity, returned by /health and stored in the state file, so `stop` can verify
    /// that whatever listens on the port is this server before it sends the bearer token.
    pub instance: String,
    pub git_jobs: AtomicUsize,
    pub heavy_jobs: AtomicUsize,
    /// Latest /api/search id per client address: a newer search from the same address stops the older scan
    /// (an aborted browser fetch does not close the server-side work otherwise).
    pub search_gen: Mutex<HashMap<IpAddr, Arc<std::sync::atomic::AtomicU64>>>,
    pub git_tops: Mutex<HashMap<usize, (PathBuf, String)>>,
    pub log: Option<Mutex<std::fs::File>>,
    pub quiet: bool,
    pub cookie_age: u64,
    /// Frame capabilities (memory only), see frames.rs.
    pub caps: Mutex<frames::Caps>,
    pub cap_ttl: Duration,
    /// Parsed CSV/tree results of /api/structured (small LRU), see api.rs.
    pub struct_cache: Mutex<crate::api::StructCache>,
    /// Write mode (`Config::allow_edit`; the CLI turns it on unless --read-only / LAN), see edit.rs.
    pub edit: edit::Edit,
}

pub struct Running {
    pub state: Arc<State>,
    pub addr: SocketAddr,
    join: std::thread::JoinHandle<&'static str>,
}

impl Running {
    /// Block until the server stops (ttl, idle, shutdown request, Ctrl-C). Returns the reason.
    pub fn wait(self) -> &'static str {
        self.join.join().unwrap_or("crashed")
    }
    pub fn stop(&self) {
        self.state.shutdown.store(true, Ordering::Relaxed);
    }
    pub fn is_finished(&self) -> bool {
        self.join.is_finished()
    }
}

/// Release a counted slot on drop.
pub struct Slot<'a>(&'a AtomicUsize);
impl<'a> Slot<'a> {
    pub fn acquire(c: &'a AtomicUsize, max: usize) -> Option<Slot<'a>> {
        let mut cur = c.load(Ordering::Relaxed);
        loop {
            if cur >= max {
                return None;
            }
            match c.compare_exchange(cur, cur + 1, Ordering::AcqRel, Ordering::Relaxed) {
                Ok(_) => return Some(Slot(c)),
                Err(x) => cur = x,
            }
        }
    }
}
impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

pub fn root_name(p: &std::path::Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string_lossy().into_owned())
}

pub fn start(cfg: Config) -> Result<Running, String> {
    if cfg.token.len() < 16 {
        return Err("token must be at least 16 characters".into());
    }
    let mut roots: Vec<Root> = Vec::new();
    for p in &cfg.roots {
        let c = sec::canonical(p).map_err(|e| format!("cannot use root {}: {e}", p.display()))?;
        if !c.is_dir() {
            return Err(format!("root is not a directory: {}", c.display()));
        }
        if roots.iter().any(|r| r.path == c) {
            continue;
        }
        let id = format!("r{}", roots.len());
        roots.push(Root { id, name: root_name(&c), path: c });
    }
    if roots.is_empty() {
        return Err("no roots".into());
    }
    if cfg.allow_edit && !edit::bind_allows_edit(cfg.bind) {
        return Err(format!("--allow-edit is not available on {}: use Tailscale or localhost", cfg.bind));
    }
    let no_arm = cfg.edit_no_arm && edit::is_tailnet_range(cfg.bind);
    let mut edit = edit::Edit::with_arm(cfg.allow_edit, no_arm, cfg.state_dir.as_deref())?;
    if let Some(f) = cfg.owner_check.clone() {
        edit.set_owner_check(f);
    }
    let cfg_state_dir = cfg.state_dir.clone();
    let listener = TcpListener::bind(SocketAddr::new(cfg.bind, cfg.port)).map_err(|e| format!("cannot bind {}:{}: {e}", cfg.bind, cfg.port))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let mut hosts: Vec<String> = vec!["127.0.0.1".into(), "localhost".into(), "::1".into()];
    if !cfg.bind.is_unspecified() {
        hosts.push(cfg.bind.to_string().to_ascii_lowercase());
    }
    for h in &cfg.extra_hosts {
        let h = h.to_ascii_lowercase();
        if !h.is_empty() && !hosts.contains(&h) {
            hosts.push(h);
        }
    }
    let log = match &cfg.log {
        Some(p) => Some(Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(p).map_err(|e| format!("cannot open log {}: {e}", p.display()))?)),
        None => None,
    };
    let now = Instant::now();
    let cookie_age = cfg.ttl.map(|t| t.as_secs().clamp(60, 30 * 86400)).unwrap_or(30 * 86400);
    let state = Arc::new(State {
        roots,
        token: cfg.token,
        allow_secrets: cfg.allow_secrets,
        trust_git: cfg.trust_git,
        hosts,
        port: addr.port(),
        deadline: cfg.ttl.map(|t| now + t),
        idle: cfg.idle,
        last_activity: Mutex::new(now),
        sessions: Mutex::new(Vec::new()),
        lockout: Mutex::new(Lockout::new()),
        recents: Mutex::new(VecDeque::new()),
        shutdown: AtomicBool::new(false),
        conns: AtomicUsize::new(0),
        per_ip: Mutex::new(HashMap::new()),
        ip_cap: cfg.max_conns_per_ip.max(1),
        loopback_cap: cfg.max_conns_loopback.max(1),
        instance: sys::random_hex(12)?,
        git_jobs: AtomicUsize::new(0),
        heavy_jobs: AtomicUsize::new(0),
        search_gen: Mutex::new(HashMap::new()),
        git_tops: Mutex::new(HashMap::new()),
        log,
        quiet: cfg.quiet,
        cookie_age,
        caps: Mutex::new(HashMap::new()),
        cap_ttl: cfg.cap_ttl.max(Duration::from_secs(1)),
        struct_cache: Mutex::new(Default::default()),
        edit,
    });
    let st = state.clone();
    if let Some(dir) = cfg_state_dir {
        state.edit.publish_code(&dir, addr.port())?;
    }
    let join = std::thread::Builder::new()
        .name("nib-web-accept".into())
        .spawn(move || {
            let r = accept_loop(listener, st.clone());
            st.edit.remove_code_file();
            r
        })
        .map_err(|e| e.to_string())?;
    Ok(Running { state, addr, join })
}

fn accept_loop(listener: TcpListener, st: Arc<State>) -> &'static str {
    loop {
        if st.shutdown.load(Ordering::Relaxed) {
            return "shutdown";
        }
        if sys::ctrl_c_requested() {
            return "interrupted";
        }
        if let Some(d) = st.deadline {
            if Instant::now() >= d {
                return "ttl expired";
            }
        }
        if let Some(idle) = st.idle {
            let last = st.last_activity.lock().map(|g| *g).unwrap_or_else(|_| Instant::now());
            if last.elapsed() >= idle {
                return "idle timeout";
            }
        }
        match listener.accept() {
            Ok((stream, peer)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_nodelay(true);
                // Over a cap: close at once without a response (writing from the accept thread could
                // itself be stalled by a hostile peer).
                let Some(ip_slot) = IpGuard::acquire(&st, peer.ip()) else { continue };
                let Some(slot) = Slot::acquire(&st.conns, MAX_CONNS) else { continue };
                // The slot is moved into the worker thread via a raw counter decrement.
                std::mem::forget(slot);
                let st2 = st.clone();
                let spawned = std::thread::Builder::new().stack_size(1 << 20).spawn(move || {
                    let _guard = ConnGuard(&st2.conns);
                    let _ip = ip_slot;
                    serve_conn(&st2, stream);
                });
                if spawned.is_err() {
                    st.conns.fetch_sub(1, Ordering::AcqRel);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// One counted connection of a client; released on drop.
struct IpGuard {
    st: Arc<State>,
    key: IpAddr,
}

impl IpGuard {
    fn acquire(st: &Arc<State>, ip: IpAddr) -> Option<IpGuard> {
        let key = sec::ip_key(ip);
        let cap = if ip.is_loopback() { st.loopback_cap } else { st.ip_cap };
        let mut m = st.per_ip.lock().ok()?;
        let n = m.entry(key).or_insert(0);
        if *n >= cap {
            return None;
        }
        *n += 1;
        Some(IpGuard { st: st.clone(), key })
    }
}

impl Drop for IpGuard {
    fn drop(&mut self) {
        if let Ok(mut m) = self.st.per_ip.lock() {
            if let Some(n) = m.get_mut(&self.key) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    m.remove(&self.key);
                }
            }
        }
    }
}

struct ConnGuard<'a>(&'a AtomicUsize);
impl Drop for ConnGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn common_headers(r: &Response, _req: Option<&Request>) -> Vec<(&'static str, String)> {
    let has = |n: &str| r.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(n));
    let mut v: Vec<(&'static str, String)> = vec![("X-Content-Type-Options", "nosniff".into()), ("Referrer-Policy", "no-referrer".into())];
    // frame responses (frames.rs) set their own framing / caching / CORP headers
    for (n, d) in [("X-Frame-Options", "DENY"), ("Cache-Control", "no-store"), ("Cross-Origin-Resource-Policy", "same-origin")] {
        if !has(n) {
            v.push((n, d.into()));
        }
    }
    if !r.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-security-policy")) {
        v.push(("Content-Security-Policy", CSP.into()));
    }
    v
}

fn serve_conn(st: &State, mut stream: TcpStream) {
    let mut req = match http::read_request(&mut stream) {
        Ok(r) => r,
        Err((code, msg)) => {
            let r = Response::error(code, msg);
            let h = common_headers(&r, None);
            http::write_response(&mut stream, r, &h);
            return;
        }
    };
    let resp = handle(st, &mut req, &mut stream);
    if st.log.is_some() || !st.quiet {
        // never log the query string (it can carry the one-time ?t= token) nor cookies/headers
        let line = format!("{} {} {} -> {}", req.peer.ip(), req.method, frames::redact(&req.path), resp.status);
        log(st, &line);
    }
    let mut h = common_headers(&resp, Some(&req));
    if resp.status == 429 {
        h.push(("Retry-After", "5".into()));
    }
    http::write_response(&mut stream, resp, &h);
}

pub fn log(st: &State, line: &str) {
    // request data (paths) must not be able to forge or hide log lines
    let line = &sys::sanitize_log(line);
    if !st.quiet {
        eprintln!("[nib-web] {line}");
    }
    if let Some(f) = &st.log {
        if let Ok(mut f) = f.lock() {
            let _ = writeln!(f, "{} {line}", sys::now_secs());
        }
    }
}

#[derive(PartialEq, Clone, Copy)]
pub enum AuthKind {
    Bearer,
    Cookie,
}

fn bearer_of(req: &Request) -> Option<&str> {
    let h = req.header("authorization")?;
    let (scheme, rest) = h.split_once(' ')?;
    if scheme.eq_ignore_ascii_case("bearer") {
        Some(rest.trim())
    } else {
        None
    }
}

/// Session cookie name; per port, because browsers share cookies between ports of the same host.
fn cookie_name(port: u16) -> String {
    format!("nibsid_{port}")
}

fn cookie_sid<'a>(req: &'a Request, name: &str) -> Option<&'a str> {
    for h in req.headers.iter().filter(|(k, _)| k == "cookie") {
        for part in h.1.split(';') {
            if let Some((k, v)) = part.trim().split_once('=') {
                if k == name {
                    return Some(v);
                }
            }
        }
    }
    None
}

fn new_session(st: &State) -> Result<String, ApiErr> {
    let sid = sys::random_hex(16).map_err(|e| ApiErr::new(500, e))?;
    let mut s = st.sessions.lock().map_err(|_| ApiErr::new(500, "state poisoned"))?;
    let now = Instant::now();
    s.retain(|(_, exp)| *exp > now);
    if s.len() >= MAX_SESSIONS {
        s.remove(0);
    }
    s.push((sid.clone(), now + Duration::from_secs(st.cookie_age)));
    Ok(sid)
}

fn session_valid(st: &State, sid: &str) -> bool {
    let now = Instant::now();
    let Ok(s) = st.sessions.lock() else { return false };
    let mut ok = false;
    for (k, exp) in s.iter() {
        // no early exit: constant work over the list
        if sec::ct_eq(k.as_bytes(), sid.as_bytes()) && *exp > now {
            ok = true;
        }
    }
    ok
}

/// The session id of a cookie-authenticated request.
fn session_id(st: &State, req: &Request, kind: AuthKind) -> Option<String> {
    if kind != AuthKind::Cookie {
        return None;
    }
    cookie_sid(req, &cookie_name(st.port)).map(str::to_string)
}

fn is_local_peer(req: &Request) -> bool {
    req.peer.ip().is_loopback() || req.peer.ip() == req.local.ip()
}

fn public_asset(path: &str) -> Option<(&'static str, &'static str)> {
    match path {
        "/" | "/index.html" => Some(("text/html; charset=utf-8", crate::ui::INDEX_HTML)),
        "/app.css" => Some(("text/css; charset=utf-8", crate::ui::APP_CSS)),
        "/app.js" => Some(("text/javascript; charset=utf-8", crate::ui::APP_JS)),
        _ => None,
    }
}

/// What the pre-body pipeline decided.
enum Pre {
    Done(Response),
    Auth(AuthKind),
}

/// Full pipeline: Host check -> method -> token exchange -> public assets -> auth -> Origin ->
/// (only now) read the body -> route. An unauthenticated request never gets its body read.
pub fn handle(st: &State, req: &mut Request, stream: &mut TcpStream) -> Response {
    let kind = match preflight(st, req) {
        Pre::Done(r) => return r,
        Pre::Auth(k) => k,
    };
    // write endpoints: every gate (enabled, session, CSRF, armed, rate) runs before the body is read
    let gate = match edit::write_op(req) {
        Some(op) => match edit::gate(st, req, kind, op, session_id(st, req, kind)) {
            Ok(g) => Some(g),
            Err(ApiErr(code, msg)) => return Response::error(code, &msg),
        },
        None => None,
    };
    if gate.is_none() && req.clen > 1024 * 1024 {
        return Response::error(413, "body too large");
    }
    if req.method == "POST" {
        if let Err((code, msg)) = http::read_body(stream, req) {
            return Response::error(code, msg);
        }
    }
    touch(st);
    if let Some(g) = gate {
        return edit::dispatch(st, req, &g);
    }
    route(st, req, kind)
}

fn bad_guess(st: &State, ip: IpAddr, msg: &str) -> Response {
    if let Some(r) = locked_response(st, ip) {
        return r;
    }
    record_failure(st, ip);
    Response::error(401, msg)
}

fn clear_cookie(st: &State) -> String {
    format!("{}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0", cookie_name(st.port))
}

fn preflight(st: &State, req: &Request) -> Pre {
    if !sec::host_allowed(req.header("host"), &st.hosts, st.port) {
        return Pre::Done(Response::error(403, "host not allowed"));
    }
    if req.method != "GET" && req.method != "POST" {
        return Pre::Done(Response::error(405, "method not allowed").header("Allow", "GET, POST"));
    }
    let is_get = req.method == "GET";
    let ip = req.peer.ip();

    let t_param = if is_get { req.q("t") } else { None };
    let bearer = bearer_of(req);
    let cname = cookie_name(st.port);
    let sid = cookie_sid(req, &cname);

    // 1. one-time token exchange (any GET): set the cookie and redirect without the token.
    // A correct token always works (lockout only throttles wrong guesses).
    if let Some(t) = t_param {
        if sec::ct_eq(t.as_bytes(), st.token.as_bytes()) {
            let sid = match new_session(st) {
                Ok(s) => s,
                Err(e) => return Pre::Done(Response::error(e.0, &e.1)),
            };
            lockout_ok(st, ip);
            // --tailscale: a session opened from one of the owner's own devices may write without the arm code
            st.edit.trust_new_session(&sid, ip);
            let rest: Vec<&str> = req
                .raw_query
                .split('&')
                .filter(|p| {
                    // drop every parameter whose *decoded* name is `t` (also `%74=...`)
                    let k = p.split_once('=').map(|(k, _)| k).unwrap_or(p);
                    !p.is_empty() && http::pct_decode(k, true).as_deref() != Some("t")
                })
                .collect();
            // never let the redirect become protocol-relative (`//host`) or backslash-relative
            let path = format!("/{}", req.path.trim_start_matches(['/', '\\']));
            let mut loc = http::pct_encode(&path);
            if !rest.is_empty() {
                loc.push('?');
                loc.push_str(&rest.join("&"));
            }
            return Pre::Done(
                Response::new(302, "text/plain; charset=utf-8", Vec::new())
                    .header("Location", loc)
                    .header("Set-Cookie", format!("{cname}={sid}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}", st.cookie_age)),
            );
        }
        return Pre::Done(bad_guess(st, ip, "invalid token"));
    }

    // 2. public: the shell page (no data), static assets, health
    if is_get {
        if let Some((ct, body)) = public_asset(&req.path) {
            touch(st);
            return Pre::Done(Response::new(200, ct, body.as_bytes().to_vec()));
        }
        if frames::is_frame_path(&req.path) {
            // authorised by the capability in the path (a sandboxed iframe sends no cookie)
            touch(st);
            return Pre::Done(frames::serve(st, req));
        }
        if req.path == "/health" {
            return Pre::Done(Response::json(200, &serde_json::json!({ "ok": true, "instance": st.instance })));
        }
    }

    // 3. authentication
    let kind = if let Some(b) = bearer {
        if sec::ct_eq(b.as_bytes(), st.token.as_bytes()) {
            lockout_ok(st, ip);
            AuthKind::Bearer
        } else {
            return Pre::Done(bad_guess(st, ip, "invalid credentials"));
        }
    } else if let Some(s) = sid {
        if session_valid(st, s) {
            lockout_ok(st, ip);
            AuthKind::Cookie
        } else {
            // A stale/forged cookie is not a password guess (sessions are random 128 bit and a restart
            // invalidates them): do not count it, clear it so the browser falls back to the token link.
            return Pre::Done(Response::error(401, "invalid or expired session").header("Set-Cookie", clear_cookie(st)));
        }
    } else {
        return Pre::Done(Response::error(401, "authentication required"));
    };

    // 4. state-changing requests: Origin must match Host (absent only allowed with Bearer)
    if !is_get {
        let host = req.header("host").unwrap_or("");
        match sec::origin_check(req.header("origin"), host) {
            Err(()) => return Pre::Done(Response::error(403, "cross-origin request refused")),
            Ok(false) if kind != AuthKind::Bearer => return Pre::Done(Response::error(403, "origin required")),
            _ => {}
        }
        if let Some(sf) = req.header("sec-fetch-site") {
            if sf.eq_ignore_ascii_case("cross-site") {
                return Pre::Done(Response::error(403, "cross-site request refused"));
            }
        }
    }
    Pre::Auth(kind)
}

fn lockout_ok(st: &State, ip: IpAddr) {
    if let Ok(mut l) = st.lockout.lock() {
        l.ok(ip);
    }
}

fn touch(st: &State) {
    if let Ok(mut l) = st.last_activity.lock() {
        *l = Instant::now();
    }
}

fn locked_response(st: &State, ip: IpAddr) -> Option<Response> {
    let l = st.lockout.lock().ok()?;
    l.locked(ip, Instant::now()).map(|d| Response::error(429, "too many failed attempts").header("Retry-After", d.as_secs().max(1).to_string()))
}

fn record_failure(st: &State, ip: IpAddr) {
    if let Ok(mut l) = st.lockout.lock() {
        l.fail(ip, Instant::now());
    }
}

fn route(st: &State, req: &Request, kind: AuthKind) -> Response {
    let p = req.path.as_str();
    let get = req.method == "GET";
    let res: Result<Response, ApiErr> = match (get, p) {
        (true, "/api/info") => api::info(st, edit::status_json(st, session_id(st, req, kind).as_deref(), req.peer.ip())),
        (true, "/api/edit/read") => edit::read_file(st, req),
        (true, "/api/tree") => api::tree(st, req),
        (true, "/api/file") => api::file(st, req),
        (true, "/raw") => api::raw(st, req),
        (true, "/api/render") => api::render(st, req),
        (true, "/api/structured") => api::structured(st, req),
        (true, "/api/changes") => api::changes(st, req),
        (true, "/api/diff") => api::diff(st, req),
        (true, "/api/log") => api::log(st, req),
        (true, "/api/branches") => api::branches(st, req),
        (true, "/api/range") => api::range(st, req),
        (true, "/api/commit") => api::commit(st, req),
        (true, "/api/compare") => api::compare(st, req),
        (true, "/api/conflict") => crate::conflict::get(st, req),
        (true, "/api/search") => api::search(st, req),
        (true, "/api/frame-cap") => frames::cap_get(st, req),
        (false, "/api/frame-cap") => frames::cap_post(st, req),
        (true, "/api/sqlite/tables") => api::sqlite_tables(st, req),
        (true, "/api/sqlite/page") => api::sqlite_page(st, req),
        (false, "/api/sqlite/query") => api::sqlite_query(st, req),
        (false, "/api/preview/open") => {
            if kind != AuthKind::Bearer {
                Err(ApiErr::new(403, "bearer token required"))
            } else {
                api::preview_open(st, req)
            }
        }
        (false, "/api/shutdown") => {
            if kind != AuthKind::Bearer || !is_local_peer(req) {
                Err(ApiErr::new(403, "loopback and bearer token required"))
            } else {
                st.shutdown.store(true, Ordering::Relaxed);
                Ok(Response::json(200, &serde_json::json!({ "ok": true })))
            }
        }
        (_, "/api/info" | "/api/tree" | "/api/file" | "/raw" | "/api/render" | "/api/structured" | "/api/changes" | "/api/diff" | "/api/log" | "/api/branches" | "/api/range" | "/api/commit" | "/api/compare" | "/api/search" | "/api/sqlite/tables" | "/api/sqlite/page" | "/api/sqlite/query" | "/api/preview/open" | "/api/shutdown" | "/api/edit/read" | "/api/arm" | "/api/disarm" | "/api/stage" | "/api/unstage" | "/api/discard" | "/api/save" | "/api/conflict" | "/api/resolve") => {
            Err(ApiErr::new(405, "method not allowed"))
        }
        _ => Err(ApiErr::new(404, "not found")),
    };
    match res {
        Ok(r) => r,
        Err(ApiErr(code, msg)) => Response::error(code, &msg),
    }
}
