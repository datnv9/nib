//! Embedded WebView2 (wry `build_as_child`) for the HTML preview and the off-screen Mermaid renderer.
//!
//! Zero cost until first use: nothing here touches WebView2 at startup (the runtime probe, the temp data dir and
//! the browser processes all appear lazily). Every webview shares one throw-away user-data dir under `%TEMP%` and
//! the SAME browser args (different args per webview make later creations fail with 0x8007139F).
//!
//! Hardening (see docs/architecture.md, security model): scripts off by default with a per-file
//! runtime toggle, no network (CSP + `--host-resolver-rules` + a `WebResourceRequested` filter that answers 403 to
//! everything not served by us), only the initial document may navigate, no popups / downloads / permissions /
//! devtools / context menu / zoom / accelerators / autofill / host objects, and the file's folder is served read-only
//! through a custom protocol that refuses anything outside it and secrets-like names.
use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    collections::VecDeque,
    num::NonZeroIsize,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle};
use webview2_com::{take_pwstr, Microsoft::Web::WebView2::Win32::*, WebResourceRequestedEventHandler};
use windows::core::{w, Interface, PWSTR};
use wry::{
    dpi,
    http::{Request, Response},
    NewWindowResponse, PermissionResponse, Rect, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows,
};

/// Max simultaneously alive HTML previews (panes are capped at 3 as well).
pub const MAX_HTML: usize = 3;
/// Biggest file the preview protocol will serve (bytes).
pub const MAX_SERVE: u64 = 16 * 1024 * 1024;
/// Our two fake origins. Everything else is "network" and gets blocked.
const MMD_SCHEME: &str = "nibmermaid";
/// Path of the preview document itself (it is served from the editor buffer, not from disk).
pub const MAIN_PATH: &str = "/__nib_preview__.html";

/// Browser args: ONE constant for every webview (see module docs). Network is dead on purpose: no name resolves
/// (not even `*.localhost`), every connection goes to a dead proxy (loopback is NOT exempt via `<-loopback>`), and
/// WebRTC may not use UDP outside a proxy. Our pages are answered in-process by the custom protocol and never need a socket.
pub const BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --host-resolver-rules=\"MAP * ~NOTFOUND\" --proxy-server=http://127.0.0.1:9 --proxy-bypass-list=<-loopback> --force-webrtc-ip-handling-policy=disable_non_proxied_udp --webrtc-ip-handling-policy=disable_non_proxied_udp";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind { Html, Mermaid }

/// Browser args used for a webview of `kind`. Identical for every kind on purpose (tested).
pub fn browser_args(_kind: Kind) -> &'static str { BROWSER_ARGS }

fn origin(scheme: &str) -> String { format!("http://{scheme}.localhost/") }

/// Fresh unguessable custom-scheme name per HTML webview (`nibh` + 32 hex): a separate origin each, so localStorage /
/// IndexedDB / BroadcastChannel are never shared between previews.
pub fn random_scheme() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut out = String::from("nibh");
    for _ in 0..2 { out.push_str(&format!("{:016x}", std::collections::hash_map::RandomState::new().build_hasher().finish())); }
    out
}

// ---------------- pure helpers (unit tested) ----------------

/// Name of the per-process user-data dir below `%TEMP%`.
pub fn data_dir_name(pid: u32) -> String { format!("nib-wv-{pid}") }

/// `nib-wv-1234` -> 1234 (strict: digits only, nothing else).
pub fn parse_data_dir_pid(name: &str) -> Option<u32> {
    let d = name.strip_prefix("nib-wv-")?;
    if d.is_empty() || d.len() > 10 || !d.bytes().all(|b| b.is_ascii_digit()) { return None; }
    d.parse().ok()
}

/// Directory names (from a listing of `%TEMP%`) that belong to dead processes and may be removed.
pub fn stale_dirs(names: &[String], alive: impl Fn(u32) -> bool, me: u32) -> Vec<String> {
    names.iter().filter(|n| parse_data_dir_pid(n).is_some_and(|p| p != me && !alive(p))).cloned().collect()
}

#[link(name = "kernel32")]
extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
    fn GetExitCodeProcess(h: isize, code: *mut u32) -> i32;
    fn CloseHandle(h: isize) -> i32;
}

/// Is a process with this pid still running?
pub fn pid_alive(pid: u32) -> bool {
    unsafe {
        let h = OpenProcess(0x1000, 0, pid); // PROCESS_QUERY_LIMITED_INFORMATION
        if h == 0 { return alive_after_open_failure(std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32); }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code) != 0;
        CloseHandle(h);
        !ok || code == 259 // STILL_ACTIVE
    }
}

/// `OpenProcess` failed with `err`: only "no such process" (87 invalid parameter / 0 unknown) means dead.
/// ACCESS_DENIED (5) means the process exists (e.g. another user or an elevated instance) -> alive; so does anything unexpected.
pub fn alive_after_open_failure(err: u32) -> bool { !matches!(err, 87 | 0) }

/// Remove leftover `nib-wv-<pid>` dirs of crashed / killed instances (cheap; run on a background thread at startup).
pub fn sweep_stale(tmp: &Path) -> usize { sweep_stale_with(tmp, pid_alive) }

/// [`sweep_stale`] with an injectable liveness predicate (a dir whose pid is alive is never deleted).
pub fn sweep_stale_with(tmp: &Path, alive: impl Fn(u32) -> bool) -> usize {
    let Ok(rd) = std::fs::read_dir(tmp) else { return 0 };
    let ents: Vec<(String, PathBuf)> = rd.flatten().filter_map(|e| {
        let ft = e.file_type().ok()?;
        (ft.is_dir() && !ft.is_symlink()).then(|| (e.file_name().to_string_lossy().into_owned(), e.path()))
    }).collect();
    let names: Vec<String> = ents.iter().map(|e| e.0.clone()).collect();
    let mut n = 0;
    for name in stale_dirs(&names, alive, std::process::id()) {
        if let Some((_, p)) = ents.iter().find(|e| e.0 == name) { if std::fs::remove_dir_all(p).is_ok() { n += 1; } }
    }
    n
}

pub fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut o = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) { o.push(v); i += 3; continue; }
        }
        o.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&o).into_owned()
}

/// Why a request into the served folder was refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Deny { Traversal, Secret, Missing, Outside, Reserved }

impl Deny {
    pub fn status(self) -> u16 { match self { Deny::Missing => 404, _ => 403 } }
}

/// Names that look like credentials / key material: never served even from inside the folder. Same rules as
/// `nib-web` (`sec::blocked_name`: case-insensitive, trailing dots / spaces ignored), plus a few extras.
pub fn is_secret_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let n = n.trim_end_matches(['.', ' ']);
    const PREFIXES: [&str; 11] = [".env", "id_rsa", "id_ed25519", "id_ecdsa", "id_dsa", "credentials", ".netrc", "_netrc", "kubeconfig", ".git-credentials", ".htpasswd"];
    if PREFIXES.iter().any(|p| n.starts_with(p)) || n.ends_with(".env") { return true; }
    const EXACT: [&str; 17] = [".npmrc", ".pypirc", ".ssh", ".aws", ".gnupg", ".docker", ".kube", ".azure", ".pgpass", "secrets.json", "secret.json", ".vault-token", "terraform.tfvars", "terraform.tfvars.json", ".git", "authorized_keys", "known_hosts"];
    if EXACT.contains(&n) { return true; }
    [".pem", ".key", ".pfx", ".p12", ".kdbx", ".kdb", ".ppk", ".jks", ".keystore", ".tfstate", ".tfstate.backup", ".auto.tfvars"].iter().any(|e| n.ends_with(e))
        || n.contains(".tfstate.")
}

/// Extensions the preview protocol serves (js only while scripts are on). Everything else (json, xml, config, db, ...) is refused.
pub fn ext_allowed(p: &Path, scripts: bool) -> bool {
    match p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "html" | "htm" | "css" | "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg" | "woff" | "woff2" | "ttf" | "otf" | "mp4" | "webm" | "mp3" | "ogg" | "txt" => true,
        "js" => scripts,
        _ => false,
    }
}

/// Folders too broad to serve to a page with scripts (drive root, user profile, Downloads / Desktop / Documents, Windows dir, temp root).
pub fn too_broad(root: &Path) -> bool {
    let Ok(c) = root.canonicalize() else { return true };
    if c.parent().is_none() || c.components().count() <= 2 { return true; } // `C:\` (verbatim: prefix + root)
    let norm = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf()).to_string_lossy().to_ascii_lowercase();
    let me = norm(&c);
    let mut bad: Vec<PathBuf> = vec![];
    if let Some(h) = std::env::var_os("USERPROFILE") {
        let h = PathBuf::from(h);
        for d in ["", "Downloads", "Desktop", "Documents", "OneDrive", "AppData"] { bad.push(if d.is_empty() { h.clone() } else { h.join(d) }); }
    }
    for k in ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "ProgramData", "PUBLIC"] { if let Some(v) = std::env::var_os(k) { bad.push(PathBuf::from(v)); } }
    bad.push(std::env::temp_dir());
    bad.iter().any(|b| norm(b) == me)
}

pub const BROAD_MSG: &str = "Folder too broad: move the page into its own folder to run its scripts or load its images and styles.";

fn is_reserved_device(seg: &str) -> bool {
    let stem = seg.split('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(stem.as_str(), "con" | "prn" | "aux" | "nul" | "conin$" | "conout$")
        || ((stem.starts_with("com") || stem.starts_with("lpt")) && stem.len() == 4 && stem.as_bytes()[3].is_ascii_digit())
}

/// Map a (percent-decoded) URL path to a file strictly inside `root`; read-only, no `..`, no drive / stream syntax, no secrets.
pub fn guard(root: &Path, url_path: &str) -> Result<PathBuf, Deny> {
    let rel = url_path.strip_prefix('/').unwrap_or(url_path);
    if rel.is_empty() { return Err(Deny::Missing); }
    if rel.contains('\\') || rel.contains(':') || rel.contains('\0') || rel.contains('?') || rel.contains('*') || rel.contains('"') || rel.contains('<') || rel.contains('>') || rel.contains('|') {
        return Err(Deny::Traversal);
    }
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.ends_with('.') || seg.ends_with(' ') { return Err(Deny::Traversal); }
        if is_reserved_device(seg) { return Err(Deny::Reserved); }
        if is_secret_name(seg) { return Err(Deny::Secret); }
    }
    let full = root.join(rel);
    let (Ok(f), Ok(r)) = (full.canonicalize(), root.canonicalize()) else { return Err(Deny::Missing) };
    if !f.starts_with(&r) { return Err(Deny::Outside); }
    // A symlink / junction inside the folder must not smuggle a secret in under an innocent name.
    if f.components().filter_map(|c| c.as_os_str().to_str()).skip(r.components().count()).any(is_secret_name) { return Err(Deny::Secret); }
    if !f.is_file() { return Err(Deny::Missing); }
    Ok(f)
}

/// CSP of the user-HTML webview. Scripts are only allowed when the per-file toggle is on; nothing may reach the network.
pub fn csp_html(scripts: bool) -> String {
    let script = if scripts { "script-src 'self' 'unsafe-inline';" } else { "script-src 'none';" };
    format!("default-src 'none'; {script} style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; media-src 'self' data:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'")
}

/// CSP of the Mermaid renderer page (our own bundled script only; no eval, no network).
pub const CSP_MMD: &str = "default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; img-src data:; font-src data:; connect-src 'none'; base-uri 'none'; form-action 'none'; frame-src 'none'";

pub fn mime(p: &Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "txt" | "md" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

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

// ---------------- runtime probe ----------------

/// WebView2 runtime version, probed once at first use (about 0.2 ms; does not start any browser process).
/// `WEBVIEW2_BROWSER_EXECUTABLE_FOLDER=<bogus>` makes it report "missing" (used to test the fallback).
pub fn available() -> &'static Result<String, String> {
    static A: OnceLock<Result<String, String>> = OnceLock::new();
    A.get_or_init(|| wry::webview_version().map_err(|e| e.to_string()))
}

/// Short user-facing reason when WebView2 is not usable.
pub fn missing_note(err: &str) -> String { format!("WebView2 runtime not available ({err})") }

// ---------------- protocol handlers ----------------

fn resp(status: u16, ctype: &str, csp: &str, body: Cow<'static, [u8]>) -> Response<Cow<'static, [u8]>> {
    Response::builder().status(status).header("Content-Type", ctype).header("Content-Security-Policy", csp)
        .header("X-Content-Type-Options", "nosniff").header("Cache-Control", "no-store").body(body).unwrap_or_else(|_| Response::new(Cow::Borrowed(&[][..])))
}

/// State shared between the UI thread and the protocol handler of one HTML preview.
pub struct Shared {
    pub doc: Mutex<Arc<str>>,
    pub scripts: AtomicBool,
    pub root: PathBuf,
    /// Folder too broad: serve only the document itself, nothing from disk.
    pub broad: bool,
    stamp: Mutex<(Instant, u32)>,
}

/// Per-request caps of the preview protocol.
pub const MAX_RPS: u32 = 200;
pub const MAX_INFLIGHT: usize = 8;
static INFLIGHT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Fixed-window rate limiter: true when this request is within `MAX_RPS` per second.
pub fn rate_ok(w: &Mutex<(Instant, u32)>, now: Instant, max: u32) -> bool {
    let Ok(mut g) = w.lock() else { return false };
    if now.duration_since(g.0) >= Duration::from_secs(1) { *g = (now, 0); }
    g.1 += 1;
    g.1 <= max
}

/// Read `path` fully but never more than `cap` bytes; None when it is bigger (checked while reading, not only by metadata).
pub fn read_capped(path: &Path, cap: u64) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::Read;
    let f = std::fs::File::open(path)?;
    let mut v = Vec::new();
    f.take(cap + 1).read_to_end(&mut v)?;
    Ok(if v.len() as u64 > cap { None } else { Some(v) })
}

fn handle_html(sh: &Shared, req: &Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let scripts = sh.scripts.load(Ordering::Relaxed);
    #[cfg(feature = "testhooks")]
    let csp = if std::env::var_os("NIB_WV_NOCSP").is_some() { "default-src * data: 'unsafe-inline' 'unsafe-eval'".to_string() } else { csp_html(scripts) };
    #[cfg(not(feature = "testhooks"))]
    let csp = csp_html(scripts);
    if !rate_ok(&sh.stamp, Instant::now(), MAX_RPS) { return resp(429, "text/plain", &csp, Cow::Borrowed(b"slow down")); }
    let path = pct_decode(req.uri().path());
    if path == MAIN_PATH {
        let doc = sh.doc.lock().map(|d| d.clone()).unwrap_or_else(|_| Arc::from(""));
        if doc.len() as u64 > MAX_SERVE { return resp(413, "text/plain", &csp, Cow::Borrowed(b"too large")); }
        return resp(200, "text/html; charset=utf-8", &csp, Cow::Owned(doc.as_bytes().to_vec()));
    }
    if sh.broad { return resp(403, "text/plain", &csp, Cow::Borrowed(b"denied")); }
    match guard(&sh.root, &path) {
        Ok(full) => {
            if !ext_allowed(&full, scripts) { return resp(403, "text/plain", &csp, Cow::Borrowed(b"denied")); }
            match read_capped(&full, MAX_SERVE) {
                Ok(Some(b)) => resp(200, mime(&full), &csp, Cow::Owned(b)),
                Ok(None) => resp(413, "text/plain", &csp, Cow::Borrowed(b"too large")),
                Err(_) => resp(404, "text/plain", &csp, Cow::Borrowed(b"")),
            }
        }
        Err(d) => resp(d.status(), "text/plain", &csp, Cow::Borrowed(b"denied")),
    }
}

/// Async entry point: file reads happen on a worker thread, never on the UI thread; at most `MAX_INFLIGHT` at a time.
fn handle_html_async(sh: &Arc<Shared>, req: Request<Vec<u8>>, responder: wry::RequestAsyncResponder) {
    if INFLIGHT.fetch_add(1, Ordering::AcqRel) >= MAX_INFLIGHT {
        INFLIGHT.fetch_sub(1, Ordering::AcqRel);
        responder.respond(resp(503, "text/plain", &csp_html(false), Cow::Borrowed(b"busy")));
        return;
    }
    let sh = sh.clone();
    let spawned = std::thread::Builder::new().name("nib-wv-serve".into()).spawn(move || {
        let r = handle_html(&sh, &req);
        INFLIGHT.fetch_sub(1, Ordering::AcqRel);
        responder.respond(r);
    });
    if spawned.is_err() { INFLIGHT.fetch_sub(1, Ordering::AcqRel); }
}

/// The vendored mermaid bundle (shared with the web UI; not copied). ~5.7 MB of the binary.
static MERMAID_JS: &[u8] = include_bytes!("../../nib-web/assets/vendor/mermaid.min.js");

const MMD_PAGE: &str = "<!doctype html><html><head><meta charset=\"utf-8\"><style>html,body{margin:0;background:#fff}#out{display:inline-block;padding:4px}</style></head><body><div id=\"out\"></div><script src=\"/mermaid.min.js\"></script><script src=\"/host.js\"></script></body></html>";

/// Renderer page script: diagram text arrives as DATA (a JSON web message), never as markup; the reply carries a PNG.
const MMD_HOST_JS: &str = r#"
(function () {
  const post = o => window.chrome.webview.postMessage(JSON.stringify(o));
  const out = document.getElementById('out');
  const b64 = u8 => { let s = ''; const c = 0x8000; for (let i = 0; i < u8.length; i += c) s += String.fromCharCode.apply(null, u8.subarray(i, i + c)); return btoa(s); };
  const clean = () => { out.innerHTML = ''; document.querySelectorAll('body > [id^="dm"], body > svg').forEach(n => n.remove()); };
  window.chrome.webview.addEventListener('message', async e => {
    let m; try { m = JSON.parse(e.data); } catch (_) { return; }
    const id = m.id;
    try {
      const mu = { useMaxWidth: false };
      mermaid.initialize({ startOnLoad: false, securityLevel: 'strict', theme: m.dark ? 'dark' : 'default', flowchart: mu, sequence: mu, gantt: mu, er: mu, class: mu, state: mu, pie: mu, journey: mu, fontFamily: '"trebuchet ms",verdana,arial,sans-serif' });
      await mermaid.parse(m.text);
      const r = await mermaid.render('m' + id, m.text);
      out.innerHTML = r.svg;
      const svg = out.querySelector('svg');
      if (!svg) throw new Error('no diagram produced');
      const vb = svg.viewBox && svg.viewBox.baseVal;
      const bb = svg.getBoundingClientRect();
      const w = Math.max(1, Math.ceil((vb && vb.width) || bb.width)), h = Math.max(1, Math.ceil((vb && vb.height) || bb.height));
      svg.setAttribute('width', w); svg.setAttribute('height', h); svg.style.maxWidth = 'none';
      if (!svg.getAttribute('xmlns')) svg.setAttribute('xmlns', 'http://www.w3.org/2000/svg');
      const xml = new XMLSerializer().serializeToString(svg);
      const img = new Image();
      await new Promise((ok, bad) => { img.onload = ok; img.onerror = () => bad(new Error('could not rasterise the diagram')); img.src = 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(xml); });
      const sc = Math.max(0.25, Math.min(m.scale || 2, 8000 / Math.max(w, h), Math.sqrt(9e6 / (w * h))));
      const cv = document.createElement('canvas');
      cv.width = Math.max(1, Math.round(w * sc)); cv.height = Math.max(1, Math.round(h * sc));
      const g = cv.getContext('2d'); g.scale(sc, sc); g.drawImage(img, 0, 0, w, h);
      const url = cv.toDataURL('image/png');
      clean();
      post({ id: id, ok: true, w: w, h: h, png: url.slice(url.indexOf(',') + 1) });
    } catch (err) {
      clean();
      post({ id: id, ok: false, err: String((err && err.message) || err).slice(0, 600) });
    }
  });
  post({ ready: true });
})();
"#;

fn handle_mmd(req: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    match pct_decode(req.uri().path()).as_str() {
        "/" => resp(200, "text/html; charset=utf-8", CSP_MMD, Cow::Borrowed(MMD_PAGE.as_bytes())),
        "/host.js" => resp(200, "text/javascript; charset=utf-8", CSP_MMD, Cow::Borrowed(MMD_HOST_JS.as_bytes())),
        "/mermaid.min.js" => resp(200, "text/javascript; charset=utf-8", CSP_MMD, Cow::Borrowed(MERMAID_JS)),
        _ => resp(404, "text/plain", CSP_MMD, Cow::Borrowed(b"")),
    }
}

// ---------------- manager ----------------

/// Events the webviews send to the app (delivered on the UI thread via an async channel).
#[derive(Debug)]
pub enum Ev {
    /// A blocked link click / popup request to an http(s) URL (the app asks before opening it).
    Link(String),
    /// A message from the Mermaid renderer page.
    Mmd(String),
}

/// The app window as a plain HWND, so a webview can be built later without borrowing GPUI's `Window`.
pub struct Parent(isize);

impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let h = NonZeroIsize::new(self.0).ok_or(HandleError::Unavailable)?;
        // SAFETY: the HWND belongs to the app's main window, which outlives every webview (they are dropped at quit).
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(Win32WindowHandle::new(h))) })
    }
}

/// Queued creation request (creating a WebView2 pumps Windows messages, so it must never run inside a GPUI frame or update).
enum Req {
    Html { tab: u64, root: PathBuf, doc: Arc<str>, scripts: bool, protect: Vec<u64> },
    Engine,
}

/// Outcome of one finished creation request.
#[derive(Debug)]
pub enum Built {
    Html(u64, Result<(), String>),
    Engine(Result<(), String>),
}

/// One user-HTML preview.
pub struct Handle {
    pub view: WebView,
    last: Cell<(i32, i32, u32, u32)>,
}

impl Handle {
    /// Move / resize the native child (physical px, parent client coordinates); no-op when unchanged.
    pub fn place(&self, x: i32, y: i32, w: u32, h: u32) {
        if self.last.get() != (x, y, w, h) { set_bounds(&self.view, x, y, w, h); self.last.set((x, y, w, h)); }
    }
}

pub struct Html {
    pub tab: u64,
    pub hnd: Rc<Handle>,
    pub shared: Arc<Shared>,
    vis: Cell<bool>,
    dark: Cell<bool>,
    stamp: Cell<u64>,
}

struct Engine { view: WebView, ready: bool, created: Instant }

struct St {
    ctx: Option<WebContext>,
    dir: PathBuf,
    dir_made: bool,
    htmls: Vec<Html>,
    engine: Option<Engine>,
    shown: Vec<u64>,
    failed: Option<String>,
    clock: u64,
    building: Option<Option<u64>>,
}

pub struct Wv {
    tx: async_channel::Sender<Ev>,
    rx: RefCell<Option<async_channel::Receiver<Ev>>>,
    st: RefCell<St>,
    hwnd: Cell<isize>,
    work: RefCell<VecDeque<Req>>,
    runner: Cell<bool>,
}

impl Default for Wv {
    fn default() -> Self {
        let (tx, rx) = async_channel::unbounded();
        Wv {
            tx, rx: RefCell::new(Some(rx)),
            st: RefCell::new(St { ctx: None, dir: std::env::temp_dir().join(data_dir_name(std::process::id())), dir_made: false, htmls: vec![], engine: None, shown: vec![], failed: None, clock: 0, building: None }),
            hwnd: Cell::new(0), work: RefCell::new(VecDeque::new()), runner: Cell::new(false),
        }
    }
}

fn win_err(e: windows::core::Error) -> String { e.to_string() }

fn rect(x: i32, y: i32, w: u32, h: u32) -> Rect {
    Rect { position: dpi::PhysicalPosition::new(x, y).into(), size: dpi::PhysicalSize::new(w.max(1), h.max(1)).into() }
}

/// Position / size in physical pixels, relative to the parent window's client area.
pub fn set_bounds(view: &WebView, x: i32, y: i32, w: u32, h: u32) { let _ = view.set_bounds(rect(x, y, w, h)); }

impl Wv {
    /// Receiver of [`Ev`]s; handed out once.
    pub fn take_rx(&self) -> Option<async_channel::Receiver<Ev>> { self.rx.borrow_mut().take() }

    /// Why webviews cannot be used (probe failed, or a creation failed earlier in this session).
    pub fn unavailable(&self) -> Option<String> {
        if let Err(e) = available() { return Some(missing_note(e)); }
        self.st.borrow().failed.clone()
    }

    pub fn has_html(&self, tab: u64) -> bool { self.st.borrow().htmls.iter().any(|h| h.tab == tab) }
    pub fn count_html(&self) -> usize { self.st.borrow().htmls.len() }
    pub fn has_any(&self) -> bool { let s = self.st.borrow(); !s.htmls.is_empty() || s.engine.is_some() }
    pub fn html_view(&self, tab: u64) -> Option<Rc<Handle>> { self.st.borrow().htmls.iter().find(|h| h.tab == tab).map(|h| h.hnd.clone()) }

    pub fn dir(&self) -> PathBuf { self.st.borrow().dir.clone() }

    /// Common builder: every option here is identical for all webviews (args included).
    fn builder<'a>(ctx: &'a mut WebContext, kind: Kind) -> WebViewBuilder<'a> {
        WebViewBuilder::new_with_web_context(ctx)
            .with_incognito(true)
            .with_devtools(false)
            .with_hotkeys_zoom(false)
            .with_browser_accelerator_keys(false)
            .with_default_context_menus(false)
            .with_general_autofill_enabled(false)
            .with_clipboard(false)
            .with_background_color((255, 255, 255, 255))
            .with_theme(wry::Theme::Light)
            .with_additional_browser_args(browser_args(kind).to_string())
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
            .with_download_started_handler(|_, _| false)
            .with_permission_handler(|_| PermissionResponse::Deny)
    }

    fn ensure_ctx(st: &mut St) -> Result<(), String> {
        if st.ctx.is_none() {
            std::fs::create_dir_all(&st.dir).map_err(|e| format!("cannot create the temporary WebView2 data folder: {e}"))?;
            st.dir_made = true;
            // NEVER `None`: the default data dir is written next to the exe.
            st.ctx = Some(WebContext::new(Some(st.dir.clone())));
        }
        Ok(())
    }

    /// Remember the app window (call every frame; cheap).
    pub fn capture(&self, win: &impl HasWindowHandle) {
        if self.hwnd.get() != 0 { return; }
        if let Ok(h) = win.window_handle() { if let RawWindowHandle::Win32(w) = h.as_raw() { self.hwnd.set(w.hwnd.get()); } }
    }

    /// A creation for `tab` is queued or running.
    pub fn is_pending(&self, tab: u64) -> bool {
        self.work.borrow().iter().any(|r| matches!(r, Req::Html { tab: t, .. } if *t == tab)) || self.st.borrow().building == Some(Some(tab))
    }
    pub fn engine_pending(&self) -> bool { self.work.borrow().iter().any(|r| matches!(r, Req::Engine)) || self.st.borrow().building == Some(None) }

    /// Queue the preview webview of `tab` (HTML text `doc`, folder `root`); `protect` = previews on screen (never evicted for it).
    pub fn queue_html(&self, tab: u64, root: PathBuf, doc: Arc<str>, scripts: bool, protect: &[u64]) {
        if self.is_pending(tab) { return; }
        self.work.borrow_mut().push_back(Req::Html { tab, root, doc, scripts, protect: protect.to_vec() });
    }
    pub fn queue_engine(&self) { if !self.engine_pending() { self.work.borrow_mut().push_back(Req::Engine); } }

    /// True once per burst of work: the caller then spawns the task that drains [`Wv::build_one`].
    pub fn claim_runner(&self) -> bool {
        if self.runner.get() || self.work.borrow().is_empty() { return false; }
        self.runner.set(true);
        true
    }
    pub fn release_runner(&self) { self.runner.set(false); }

    /// Run the next queued creation. Must be called outside any GPUI borrow (message pumping happens inside).
    pub fn build_one(&self) -> Option<Built> {
        let req = self.work.borrow_mut().pop_front()?;
        let parent = Parent(self.hwnd.get());
        Some(match req {
            Req::Html { tab, root, doc, scripts, protect } => { let r = self.build_html(&parent, tab, root, doc, scripts, &protect); Built::Html(tab, r) }
            Req::Engine => Built::Engine(self.build_engine(&parent)),
        })
    }

    fn fail(&self, msg: String) -> String { self.st.borrow_mut().failed = Some(msg.clone()); msg }

    fn build_html(&self, win: &Parent, tab: u64, root: PathBuf, doc: Arc<str>, scripts: bool, protect: &[u64]) -> Result<(), String> {
        if let Err(e) = available() { return Err(missing_note(e)); }
        if win.0 == 0 { return Err("the window is not ready".into()); }
        let mut ctx = {
            let mut st = self.st.borrow_mut();
            if let Some(f) = &st.failed { return Err(f.clone()); }
            if st.htmls.iter().any(|h| h.tab == tab) { return Ok(()); }
            while st.htmls.len() >= MAX_HTML {
                // make room: drop the least recently shown preview that is not on screen
                let Some(i) = st.htmls.iter().enumerate().filter(|(_, h)| !protect.contains(&h.tab)).min_by_key(|(_, h)| h.stamp.get()).map(|(i, _)| i) else {
                    return Err(format!("at most {MAX_HTML} HTML previews can be open at once"));
                };
                clear_storage(&st.htmls[i].hnd.view);
                st.htmls.remove(i);
            }
            Self::ensure_ctx(&mut st)?;
            st.building = Some(Some(tab));
            st.ctx.take().ok_or_else(|| "WebView2 is busy".to_string())?
        };
        let broad = too_broad(&root);
        let scripts = scripts && !broad;
        let shared = Arc::new(Shared { doc: Mutex::new(doc), scripts: AtomicBool::new(scripts), root, broad, stamp: Mutex::new((Instant::now(), 0)) });
        let scheme = random_scheme();
        let start = format!("{}{}", origin(&scheme), &MAIN_PATH[1..]);
        let (nav_start, nav_prefix, tx, tx2) = (start.clone(), origin(&scheme), self.tx.clone(), self.tx.clone());
        let sh = shared.clone();
        let mut b = Self::builder(&mut ctx, Kind::Html)
            .with_asynchronous_custom_protocol(scheme.clone(), move |_id, req, responder| handle_html_async(&sh, req, responder))
            .with_navigation_handler(move |u| {
                // The initial document (and its own #fragments / reloads) only; link clicks to http(s) are offered to the app.
                if u == nav_start || u.strip_prefix(nav_start.as_str()).is_some_and(|r| r.starts_with('#')) { return true; }
                if !u.starts_with(&nav_prefix) && crate::preview::is_openable_url(&u) { let _ = tx.try_send(Ev::Link(u)); }
                false
            })
            .with_url(&start);
        let nw_tx = tx2;
        b = b.with_new_window_req_handler(move |u, _| {
            if crate::preview::is_openable_url(&u) { let _ = nw_tx.try_send(Ev::Link(u)); }
            NewWindowResponse::Deny
        });
        #[cfg(feature = "testhooks")]
        let lockdown = std::env::var_os("NIB_WV_NOLOCKDOWN").is_none();
        #[cfg(not(feature = "testhooks"))]
        let lockdown = true;
        if lockdown { b = b.with_initialization_script(LOCKDOWN_JS); }
        if !scripts { b = b.with_javascript_disabled(); }
        let view = b.with_visible(false).with_bounds(rect(0, 0, 10, 10)).build_as_child(win).map_err(|e| e.to_string());
        { let mut st = self.st.borrow_mut(); st.ctx = Some(ctx); st.building = None; }
        let view = match view { Ok(v) => v, Err(e) => return Err(self.fail(format!("WebView2 could not start: {e}"))) };
        if let Err(e) = harden(&view, Kind::Html, scripts, origin(&scheme)) {
            drop(view);
            return Err(self.fail(format!("WebView2 hardening failed: {e}")));
        }
        let mut st = self.st.borrow_mut();
        st.clock += 1;
        let stamp = st.clock;
        st.htmls.push(Html { tab, hnd: Rc::new(Handle { view, last: Cell::new((i32::MIN, 0, 0, 0)) }), shared, vis: Cell::new(false), dark: Cell::new(false), stamp: Cell::new(stamp) });
        Ok(())
    }

    /// New document text for the preview of `tab` (served from the buffer); reloads the page.
    pub fn set_doc(&self, tab: u64, text: Arc<str>) {
        let st = self.st.borrow();
        if let Some(h) = st.htmls.iter().find(|h| h.tab == tab) {
            if let Ok(mut d) = h.shared.doc.lock() { *d = text; }
            let _ = h.hnd.view.reload();
        }
    }

    /// Per-file "Run scripts" toggle: flips the setting + CSP flag and reloads.
    pub fn set_scripts(&self, tab: u64, on: bool) -> Result<(), String> {
        let st = self.st.borrow();
        let Some(h) = st.htmls.iter().find(|h| h.tab == tab) else { return Err("no preview".into()) };
        if on && h.shared.broad { return Err(BROAD_MSG.into()); }
        h.shared.scripts.store(on, Ordering::Relaxed);
        unsafe { h.hnd.view.webview().Settings().and_then(|s| s.SetIsScriptEnabled(on)).map_err(win_err)?; }
        h.hnd.view.reload().map_err(|e| e.to_string())
    }

    pub fn is_broad(&self, tab: u64) -> bool { self.st.borrow().htmls.iter().find(|h| h.tab == tab).is_some_and(|h| h.shared.broad) }

    pub fn scripts_on(&self, tab: u64) -> bool { self.st.borrow().htmls.iter().find(|h| h.tab == tab).is_some_and(|h| h.shared.scripts.load(Ordering::Relaxed)) }

    pub fn reload(&self, tab: u64) { if let Some(v) = self.html_view(tab) { let _ = v.view.reload(); } }

    pub fn drop_html(&self, tab: u64) {
        let mut st = self.st.borrow_mut();
        for h in st.htmls.iter().filter(|h| h.tab == tab) { clear_storage(&h.hnd.view); }
        st.htmls.retain(|h| h.tab != tab);
    }

    /// A GPUI element for `tab`'s preview is on screen this frame.
    pub fn mark_shown(&self, tab: u64) {
        let mut st = self.st.borrow_mut();
        if !st.shown.contains(&tab) { st.shown.push(tab); }
        st.clock += 1;
        let c = st.clock;
        if let Some(h) = st.htmls.iter().find(|h| h.tab == tab) { h.stamp.set(c); }
    }

    /// End of a frame: drop previews of closed tabs, evict beyond the cap, show only what is on screen and not covered
    /// by a menu / modal (a native child window always paints above GPUI content), follow the theme.
    pub fn finish_frame(&self, live: &[u64], overlay: bool, dark: bool) {
        let mut st = self.st.borrow_mut();
        for h in st.htmls.iter().filter(|h| !live.contains(&h.tab)) { clear_storage(&h.hnd.view); }
        st.htmls.retain(|h| live.contains(&h.tab));
        while st.htmls.len() > MAX_HTML {
            let shown = st.shown.clone();
            let Some(i) = st.htmls.iter().enumerate().filter(|(_, h)| !shown.contains(&h.tab)).min_by_key(|(_, h)| h.stamp.get()).map(|(i, _)| i) else { break };
            clear_storage(&st.htmls[i].hnd.view);
            st.htmls.remove(i);
        }
        for h in &st.htmls {
            let want = st.shown.contains(&h.tab) && !overlay;
            if h.vis.get() != want { let _ = h.hnd.view.set_visible(want); h.vis.set(want); }
            if h.dark.get() != dark { let _ = h.hnd.view.set_theme(if dark { wry::Theme::Dark } else { wry::Theme::Light }); h.dark.set(dark); }
        }
        st.shown.clear();
    }

    /// GPUI got a mouse-down: take Win32 focus back from any child webview so keys reach the app again.
    pub fn focus_parent(&self) {
        let st = self.st.borrow();
        if let Some(h) = st.htmls.iter().find(|h| h.vis.get()) { let _ = h.hnd.view.focus_parent(); }
    }

    // ---- Mermaid renderer (one hidden webview, diagrams rendered one at a time) ----

    pub fn engine_exists(&self) -> bool { self.st.borrow().engine.is_some() }
    pub fn engine_ready(&self) -> bool { self.st.borrow().engine.as_ref().is_some_and(|e| e.ready) }
    pub fn engine_age(&self) -> Option<Duration> { self.st.borrow().engine.as_ref().map(|e| e.created.elapsed()) }
    pub fn set_engine_ready(&self) { if let Some(e) = self.st.borrow_mut().engine.as_mut() { e.ready = true; } }
    pub fn drop_engine(&self) { self.st.borrow_mut().engine = None; }

    /// Start the hidden renderer (scripts ON, but only for our generated page and its bundled script).
    fn build_engine(&self, win: &Parent) -> Result<(), String> {
        if let Err(e) = available() { return Err(missing_note(e)); }
        if win.0 == 0 { return Err("the window is not ready".into()); }
        let mut ctx = {
            let mut st = self.st.borrow_mut();
            if let Some(f) = &st.failed { return Err(f.clone()); }
            if st.engine.is_some() { return Ok(()); }
            Self::ensure_ctx(&mut st)?;
            st.building = Some(None);
            st.ctx.take().ok_or_else(|| "WebView2 is busy".to_string())?
        };
        let start = origin(MMD_SCHEME);
        let (nav_start, tx) = (start.clone(), self.tx.clone());
        let view = Self::builder(&mut ctx, Kind::Mermaid)
            .with_custom_protocol(MMD_SCHEME.to_string(), move |_id, req| handle_mmd(req))
            .with_navigation_handler(move |u| u == nav_start)
            .with_ipc_handler(move |r| { let _ = tx.try_send(Ev::Mmd(r.body().clone())); })
            .with_url(&start)
            .with_visible(false)
            .with_bounds(rect(0, 0, 1000, 800))
            .build_as_child(win).map_err(|e| e.to_string());
        { let mut st = self.st.borrow_mut(); st.ctx = Some(ctx); st.building = None; }
        let view = match view { Ok(v) => v, Err(e) => return Err(self.fail(format!("WebView2 could not start: {e}"))) };
        if let Err(e) = harden(&view, Kind::Mermaid, true, origin(MMD_SCHEME)) {
            drop(view);
            return Err(format!("WebView2 hardening failed: {e}"));
        }
        self.st.borrow_mut().engine = Some(Engine { view, ready: false, created: Instant::now() });
        Ok(())
    }

    /// Hand one JSON message to the renderer page (as a web message string: data, never markup).
    pub fn engine_post(&self, json: &str) -> Result<(), String> {
        let st = self.st.borrow();
        let Some(e) = st.engine.as_ref() else { return Err("renderer not running".into()) };
        let h: Vec<u16> = json.encode_utf16().chain(Some(0)).collect();
        unsafe { e.view.webview().PostWebMessageAsString(windows::core::PCWSTR(h.as_ptr())).map_err(win_err) }
    }

    /// Drop every webview, then the data dir (retrying while the browser processes release it, up to ~3 s).
    pub fn shutdown(&self) {
        self.work.borrow_mut().clear();
        {
            let mut st = self.st.borrow_mut();
            st.htmls.clear();
            st.engine = None;
            st.ctx = None;
        }
        let dir = self.st.borrow().dir.clone();
        for _ in 0..30 {
            if !dir.exists() || std::fs::remove_dir_all(&dir).is_ok() { return; }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Defence in depth for the page itself (the real barriers are CSP `connect-src 'none'`, the dead proxy / resolver and the
/// request filter): remove every API that could open a socket, and make them impossible to restore.
const LOCKDOWN_JS: &str = r#"(function(){
  const dead = function(){ throw new Error('blocked'); };
  const lock = (o, k, v) => { try { Object.defineProperty(o, k, { value: v, writable: false, configurable: false }); } catch (_) {} };
  for (const k of ['RTCPeerConnection','webkitRTCPeerConnection','RTCDataChannel','RTCSessionDescription','RTCIceCandidate','WebSocket','WebTransport','EventSource','XMLHttpRequest','Worker','SharedWorker','RTCRtpSender']) lock(window, k, undefined);
  try { lock(navigator, 'sendBeacon', function(){ return false; }); } catch (_) {}
  lock(window, 'fetch', function(){ return Promise.reject(new TypeError('blocked')); });
  try { lock(navigator, 'mediaDevices', undefined); } catch (_) {}
  try { lock(navigator, 'serviceWorker', undefined); } catch (_) {}
})();"#;

/// Drop everything the page stored (cookies, localStorage, IndexedDB, caches) so nothing outlives the preview.
fn clear_storage(view: &WebView) {
    use webview2_com::ClearBrowsingDataCompletedHandler;
    unsafe {
        let Ok(w13) = view.webview().cast::<ICoreWebView2_13>() else { return };
        let Ok(p) = w13.Profile() else { return };
        let Ok(p2) = p.cast::<ICoreWebView2Profile2>() else { return };
        let _ = p2.ClearBrowsingDataAll(&ClearBrowsingDataCompletedHandler::create(Box::new(|_| Ok(()))));
    }
}

/// Settings wry does not expose, plus the network kill-switch. `scripts`: script setting at creation time.
fn harden(view: &WebView, kind: Kind, scripts: bool, allow: String) -> Result<(), String> {
    unsafe {
        let wv = view.webview();
        let s = wv.Settings().map_err(win_err)?;
        s.SetIsScriptEnabled(scripts || kind == Kind::Mermaid).map_err(win_err)?;
        s.SetAreHostObjectsAllowed(false).map_err(win_err)?;
        s.SetIsWebMessageEnabled(kind == Kind::Mermaid).map_err(win_err)?;
        s.SetIsStatusBarEnabled(false).map_err(win_err)?;
        s.SetAreDevToolsEnabled(false).map_err(win_err)?;
        s.SetAreDefaultContextMenusEnabled(false).map_err(win_err)?;
        s.SetIsZoomControlEnabled(false).map_err(win_err)?;
        s.SetIsBuiltInErrorPageEnabled(false).map_err(win_err)?;
        if let Ok(s4) = s.cast::<ICoreWebView2Settings4>() { s4.SetIsPasswordAutosaveEnabled(false).map_err(win_err)?; s4.SetIsGeneralAutofillEnabled(false).map_err(win_err)?; }
        if let Ok(s3) = s.cast::<ICoreWebView2Settings3>() { s3.SetAreBrowserAcceleratorKeysEnabled(false).map_err(win_err)?; }
        if let Ok(s5) = s.cast::<ICoreWebView2Settings5>() { s5.SetIsPinchZoomEnabled(false).map_err(win_err)?; }
        if let Ok(s6) = s.cast::<ICoreWebView2Settings6>() { s6.SetIsSwipeNavigationEnabled(false).map_err(win_err)?; }
        // Network kill-switch: any request that is not ours (or a data: URI) gets a synthetic 403 and never leaves the process.
        let env = view.environment();
        wv.AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL).map_err(win_err)?;
        let mut tok = 0i64;
        wv.add_WebResourceRequested(&WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let req = args.Request()?;
            let mut u = PWSTR::null();
            req.Uri(&mut u)?;
            let u = take_pwstr(u);
            if !(u.starts_with(&allow) || u.starts_with("data:")) {
                let r = env.CreateWebResourceResponse(None, 403, w!("Blocked"), w!("Content-Type: text/plain"))?;
                args.SetResponse(&r)?;
            }
            Ok(())
        })), &mut tok).map_err(win_err)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn site() -> PathBuf {
        let d = std::env::temp_dir().join(format!("nib-wvtest-{}-{:?}", std::process::id(), std::thread::current().id()).replace(['(', ')'], ""));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("site/img")).unwrap();
        std::fs::write(d.join("site/a.html"), "<p>a</p>").unwrap();
        std::fs::write(d.join("site/style.css"), "p{}").unwrap();
        std::fs::write(d.join("site/img/x.png"), [1u8, 2]).unwrap();
        std::fs::write(d.join("site/.env"), "TOKEN=1").unwrap();
        std::fs::write(d.join("site/prod.env"), "TOKEN=1").unwrap();
        std::fs::write(d.join("site/server.pem"), "k").unwrap();
        std::fs::write(d.join("site/my.KEY"), "k").unwrap();
        std::fs::write(d.join("secret.txt"), "outside").unwrap();
        d
    }

    #[test]
    fn guard_serves_files_inside_the_folder() {
        let d = site();
        let root = d.join("site");
        assert!(guard(&root, "/a.html").is_ok());
        assert!(guard(&root, "/style.css").is_ok());
        assert!(guard(&root, "/img/x.png").is_ok());
        assert_eq!(guard(&root, "/nope.png"), Err(Deny::Missing));
        assert_eq!(guard(&root, "/img"), Err(Deny::Missing), "directories are not served");
        assert_eq!(guard(&root, "/"), Err(Deny::Missing));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn guard_rejects_traversal_and_syntax_tricks() {
        let d = site();
        let root = d.join("site");
        for p in ["/../secret.txt", "/img/../../secret.txt", "/%2e%2e/secret.txt", "/..\\secret.txt", "/img\\..\\..\\secret.txt", "/C:/Windows/win.ini",
            "/a.html::$DATA", "//a.html", "/./a.html", "/a.html.", "/a.html ", "/img//x.png", "/x?y", "/co:n"] {
            let dec = pct_decode(p);
            assert!(guard(&root, &dec).is_err(), "{p} -> {dec}");
        }
        assert_eq!(guard(&root, &pct_decode("/%2e%2e/secret.txt")), Err(Deny::Traversal));
        assert_eq!(guard(&root, "/con"), Err(Deny::Reserved));
        assert_eq!(guard(&root, "/NUL.txt"), Err(Deny::Reserved));
        assert_eq!(guard(&root, "/img/COM1"), Err(Deny::Reserved));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn guard_rejects_secret_names() {
        let d = site();
        let root = d.join("site");
        for p in ["/.env", "/prod.env", "/server.pem", "/my.KEY", "/.git/config", "/.ssh/id_rsa", "/id_ed25519"] {
            assert!(matches!(guard(&root, p), Err(Deny::Secret)), "{p}");
        }
        assert!(is_secret_name(".ENV.local") && is_secret_name("a.p12") && !is_secret_name("environment.html") && !is_secret_name("key.png") && !is_secret_name("monkey.txt"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn pct_decode_basics() {
        assert_eq!(pct_decode("/a%20b/%C3%A9.png"), "/a b/\u{e9}.png");
        assert_eq!(pct_decode("/100%"), "/100%");
        assert_eq!(pct_decode("/%zz%2"), "/%zz%2");
        assert_eq!(pct_decode("%2e%2E"), "..");
    }

    #[test]
    fn data_dir_names_round_trip() {
        assert_eq!(data_dir_name(4321), "nib-wv-4321");
        assert_eq!(parse_data_dir_pid("nib-wv-4321"), Some(4321));
        for bad in ["nib-wv-", "nib-wv-12a", "nib-wv--1", "nib-wv-123456789012", "xnib-wv-1", "nib-wv-1.bak", "nib-wv-1 ", "nib-web-1", ""] { assert_eq!(parse_data_dir_pid(bad), None, "{bad:?}"); }
    }

    #[test]
    fn sweep_logic_keeps_live_and_foreign_dirs() {
        let names: Vec<String> = ["nib-wv-10", "nib-wv-11", "nib-wv-12", "other", "nib-wv-x", "nib-wv-13.tmp"].iter().map(|s| s.to_string()).collect();
        let alive = |p: u32| p == 11;
        assert_eq!(stale_dirs(&names, alive, 12), vec!["nib-wv-10".to_string()], "live pid 11 and own pid 12 stay");
        assert!(stale_dirs(&names, |_| true, 0).is_empty());
    }

    #[test]
    fn sweep_removes_only_dead_pid_dirs_on_disk() {
        let tmp = std::env::temp_dir().join(format!("nib-sweep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let me = std::process::id();
        let dead = 3_999_999_u32; // far above any live pid
        for n in [format!("nib-wv-{dead}"), format!("nib-wv-{me}"), "keep-me".to_string()] { std::fs::create_dir_all(tmp.join(n).join("sub")).unwrap(); }
        std::fs::write(tmp.join(format!("nib-wv-{dead}")).join("sub/f"), "x").unwrap();
        assert!(pid_alive(me) && !pid_alive(dead));
        assert_eq!(sweep_stale(&tmp), 1);
        assert!(!tmp.join(format!("nib-wv-{dead}")).exists());
        assert!(tmp.join(format!("nib-wv-{me}")).exists() && tmp.join("keep-me").exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn sweep_never_deletes_live_pid_dirs_with_injected_predicate() {
        let tmp = std::env::temp_dir().join(format!("nib-sweep2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        for n in ["nib-wv-7001", "nib-wv-7002"] { std::fs::create_dir_all(tmp.join(n)).unwrap(); }
        assert_eq!(sweep_stale_with(&tmp, |p| p == 7001), 1);
        assert!(tmp.join("nib-wv-7001").exists() && !tmp.join("nib-wv-7002").exists());
        assert_eq!(sweep_stale_with(&tmp, |_| true), 0);
        assert!(tmp.join("nib-wv-7001").exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn open_failure_classification() {
        assert!(alive_after_open_failure(5), "access denied = process exists");
        assert!(!alive_after_open_failure(87), "invalid parameter = no such pid");
        assert!(alive_after_open_failure(1920));
    }

    #[test]
    fn network_is_dead_in_browser_args() {
        let a = browser_args(Kind::Html);
        for k in ["MAP * ~NOTFOUND", "--proxy-server=http://127.0.0.1:9", "<-loopback>", "--force-webrtc-ip-handling-policy=disable_non_proxied_udp", "--webrtc-ip-handling-policy=disable_non_proxied_udp"] { assert!(a.contains(k), "{k}"); }
        assert!(!a.contains("EXCLUDE"), "*.localhost must not resolve to 127.0.0.1");
        assert!(csp_html(true).contains("connect-src 'none'") && csp_html(false).contains("connect-src 'none'"));
        for k in ["RTCPeerConnection", "WebSocket", "sendBeacon", "fetch", "EventSource"] { assert!(LOCKDOWN_JS.contains(k)); }
    }

    #[test]
    fn schemes_are_random_per_webview() {
        let (a, b) = (random_scheme(), random_scheme());
        assert_ne!(a, b);
        assert!(a.starts_with("nibh") && a.len() == 36 && a.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()));
    }

    #[test]
    fn extension_allow_list() {
        for f in ["a.html", "a.HTM", "a.css", "a.png", "a.svg", "a.woff2", "a.mp4", "a.txt", "a.ogg"] { assert!(ext_allowed(Path::new(f), false), "{f}"); }
        assert!(!ext_allowed(Path::new("a.js"), false) && ext_allowed(Path::new("a.JS"), true));
        for f in ["a.json", "a.db", "a.sqlite", "a.xml", "a.exe", "a.config", "a", "a.yaml", "a.log", "a.md"] { assert!(!ext_allowed(Path::new(f), true), "{f}"); }
    }

    #[test]
    fn secret_names_match_nib_web_rules() {
        for n in [".env", ".ENV.local", "credentials.json", "Kubeconfig", "x.tfstate", "x.tfstate.backup", "terraform.tfvars", "secrets.json", ".pgpass", ".docker", "id_rsa.pub", "a.PEM", "KEY.key", "prod.env", ".env.", "x.auto.tfvars"] { assert!(is_secret_name(n), "{n}"); }
        for n in ["index.html", "keys.png", "environment.css", "monkey.txt"] { assert!(!is_secret_name(n), "{n}"); }
    }

    #[test]
    fn broad_folders_are_detected() {
        assert!(too_broad(Path::new("C:\\")));
        if let Some(h) = std::env::var_os("USERPROFILE") {
            let h = PathBuf::from(h);
            assert!(too_broad(&h));
            for d in ["Downloads", "Desktop", "Documents"] { if h.join(d).exists() { assert!(too_broad(&h.join(d)), "{d}"); } }
        }
        let d = site();
        assert!(!too_broad(&d.join("site")));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn serve_caps_rate_and_broad() {
        let d = site();
        let big = d.join("site/big.png");
        std::fs::write(&big, vec![0u8; 1000]).unwrap();
        assert!(read_capped(&big, 1000).unwrap().is_some());
        assert!(read_capped(&big, 999).unwrap().is_none());
        let w = Mutex::new((Instant::now(), 0));
        let t = Instant::now();
        assert!((0..MAX_RPS).all(|_| rate_ok(&w, t, MAX_RPS)));
        assert!(!rate_ok(&w, t, MAX_RPS));
        assert!(rate_ok(&w, t + Duration::from_millis(1100), MAX_RPS));
        let sh = |broad| Shared { doc: Mutex::new(Arc::from("<p>x</p>")), scripts: AtomicBool::new(false), root: d.join("site"), broad, stamp: Mutex::new((Instant::now(), 0)) };
        let get = |s: &Shared, p: &str| handle_html(s, &Request::builder().uri(format!("http://x.localhost{p}")).body(vec![]).unwrap()).status().as_u16();
        assert_eq!(get(&sh(false), "/style.css"), 200);
        assert_eq!(get(&sh(false), "/.env"), 403);
        assert_eq!(get(&sh(false), "/prod.env"), 403);
        std::fs::write(d.join("site/data.json"), "{}").unwrap();
        std::fs::write(d.join("site/app.js"), "1").unwrap();
        assert_eq!(get(&sh(false), "/data.json"), 403);
        assert_eq!(get(&sh(false), "/app.js"), 403, "js refused while scripts are off");
        assert_eq!(get(&sh(false), MAIN_PATH), 200);
        assert_eq!(get(&sh(true), MAIN_PATH), 200);
        assert_eq!(get(&sh(true), "/style.css"), 403, "broad folder: nothing from disk");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn browser_args_identical_for_every_webview() {
        assert_eq!(browser_args(Kind::Html), browser_args(Kind::Mermaid));
        assert!(browser_args(Kind::Html).contains("host-resolver-rules"));
    }

    #[test]
    fn csp_blocks_network_and_gates_scripts() {
        let off = csp_html(false);
        let on = csp_html(true);
        assert!(off.contains("script-src 'none';"));
        assert!(on.contains("script-src 'self' 'unsafe-inline'"));
        for c in [&off, &on] {
            assert!(c.starts_with("default-src 'none'") && c.contains("img-src 'self' data:") && c.contains("style-src 'self'") && c.contains("frame-src 'none'") && c.contains("form-action 'none'"));
            assert!(!c.contains("http:") && !c.contains("https:") && !c.contains(" * "));
        }
        assert!(CSP_MMD.contains("connect-src 'none'") && !CSP_MMD.contains("unsafe-eval"));
    }

    #[test]
    fn base64_decodes() {
        assert_eq!(b64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(b64_decode("aGVsbG8").unwrap(), b"hello");
        assert_eq!(b64_decode("aGV sbG\n8=").unwrap(), b"hello");
        assert_eq!(b64_decode("iVBORw0KGgo=").unwrap(), [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
        assert!(b64_decode("a$b").is_none());
        assert_eq!(b64_decode("").unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn mime_table() {
        assert_eq!(mime(Path::new("a.CSS")), "text/css; charset=utf-8");
        assert_eq!(mime(Path::new("a.svg")), "image/svg+xml");
        assert_eq!(mime(Path::new("a.unknown")), "application/octet-stream");
    }

    #[test]
    fn mermaid_bundle_is_embedded() {
        assert!(MERMAID_JS.len() > 1_000_000);
        assert!(MMD_HOST_JS.contains("securityLevel: 'strict'"));
    }
}
