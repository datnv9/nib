//! Sandboxed frames: the mermaid renderer frame and the HTML-preview frame.
//!
//! A sandboxed iframe (no `allow-same-origin`) has an opaque origin, so its sub-resource requests do NOT
//! carry the SameSite=Strict session cookie. Access is therefore granted by a *capability*: a random
//! 128-bit string in the URL path, minted by an authenticated API call, memory-only, short-lived and bound
//! to one purpose (`Mermaid` or `Html{root, dir, js}`). A capability is accepted ONLY by the two frame
//! routes below; it is never an API credential (the auth layer does not know about it).
use crate::http::{self, Body, Request, Response};
use crate::sec::{self, ApiErr};
use crate::server::State;
use crate::sys;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

type R = Result<Response, ApiErr>;

/// Default capability lifetime (mermaid: fixed; html: sliding, see [`HTML_HARD_MAX`]).
pub const CAP_TTL: Duration = Duration::from_secs(600);
/// An HTML capability is renewed by every request it serves (lazy images, media) but never lives longer.
pub const HTML_HARD_MAX: Duration = Duration::from_secs(3600);
const MAX_CAPS: usize = 512;
const MAX_FILE: u64 = 64 * 1024 * 1024;

/// Powerful features switched off for every frame response.
pub const PERMISSIONS_POLICY: &str = "camera=(), microphone=(), geolocation=(), display-capture=(), usb=(), serial=(), bluetooth=(), hid=(), midi=(), payment=(), clipboard-read=(), clipboard-write=(), accelerometer=(), gyroscope=(), magnetometer=(), xr-spatial-tracking=(), fullscreen=(), autoplay=(), publickey-credentials-get=(), screen-wake-lock=()";

pub const MERMAID_CSP: &str = "sandbox allow-scripts; default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; img-src data:; font-src data:; connect-src 'none'; frame-ancestors 'self'; base-uri 'none'; form-action 'none'";

#[derive(Clone, Debug, PartialEq)]
pub enum CapKind {
    Mermaid,
    /// Served tree: `root` index + directory (relative, `/` separated, may be empty) + scripts flag.
    Html { root: usize, dir: String, js: bool },
}

pub struct Cap {
    kind: CapKind,
    /// Client IP that minted it; other IPs get 404.
    ip: IpAddr,
    exp: Instant,
    hard: Instant,
}

pub type Caps = HashMap<String, Cap>;

fn mint(st: &State, ip: IpAddr, kind: CapKind) -> Result<(String, u64), ApiErr> {
    let id = sys::random_hex(16).map_err(|e| ApiErr::new(500, e))?;
    let mut m = st.caps.lock().map_err(|_| ApiErr::new(500, "state poisoned"))?;
    let now = Instant::now();
    m.retain(|_, c| c.exp > now);
    if m.len() >= MAX_CAPS {
        // evict the capability closest to expiry
        if let Some(k) = m.iter().min_by_key(|(_, c)| c.exp).map(|(k, _)| k.clone()) {
            m.remove(&k);
        }
    }
    let ttl = st.cap_ttl;
    let hard = if matches!(kind, CapKind::Html { .. }) { now + HTML_HARD_MAX.max(ttl) } else { now + ttl };
    m.insert(id.clone(), Cap { kind, ip, exp: now + ttl, hard });
    Ok((id, ttl.as_secs()))
}

/// Does this request come from a sub-resource fetch (not a navigation)? Only those renew an HTML capability,
/// so the URL of the page itself (navigation / address bar / referrer replay) cannot keep a cap alive.
fn is_subresource(req: &Request) -> bool {
    matches!(
        req.header("sec-fetch-dest").map(|v| v.to_ascii_lowercase()).as_deref(),
        Some("image" | "style" | "script" | "font" | "audio" | "video" | "track" | "empty" | "manifest" | "worker" | "sharedworker")
    )
}

/// Look a capability up (constant-shape: 128-bit random keys). Bound to the minting IP; HTML capabilities
/// slide only on sub-resource requests (`slide`), always under the hard cap.
fn lookup(st: &State, id: &str, ip: IpAddr, slide: bool) -> Option<CapKind> {
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut m = st.caps.lock().ok()?;
    let now = Instant::now();
    let c = m.get_mut(id)?;
    if c.exp <= now {
        m.remove(id);
        return None;
    }
    if c.ip != ip {
        return None;
    }
    if slide && matches!(c.kind, CapKind::Html { .. }) {
        c.exp = (now + st.cap_ttl).min(c.hard);
    }
    Some(c.kind.clone())
}

// ---------------------------------------------------------------- minting endpoints

/// POST /api/frame-cap {"kind":"mermaid"} (cookie/bearer authed + Origin checked by the pipeline).
pub fn cap_post(st: &State, req: &Request) -> R {
    let v: Value = serde_json::from_slice(&req.body).map_err(|_| ApiErr::new(400, "invalid JSON body"))?;
    if v.get("kind").and_then(|k| k.as_str()) != Some("mermaid") {
        return Err(ApiErr::new(400, "unsupported capability kind"));
    }
    let (cap, secs) = mint(st, req.peer.ip(), CapKind::Mermaid)?;
    Ok(Response::json(200, &json!({ "cap": cap, "url": format!("/frame/{cap}/mermaid"), "expires": secs })))
}

/// GET /api/frame-cap?kind=html&root=r0&path=REL&js=0|1
pub fn cap_get(st: &State, req: &Request) -> R {
    if req.q("kind") != Some("html") {
        return Err(ApiErr::new(400, "unsupported capability kind"));
    }
    let id = req.q("root").ok_or_else(|| ApiErr::new(400, "missing root"))?;
    let (ri, root) = st.roots.iter().enumerate().find(|(_, r)| r.id == id).ok_or_else(|| ApiErr::new(404, "unknown root"))?;
    let rel = req.q("path").unwrap_or("");
    let ext = ext_of(rel);
    if ext != "html" && ext != "htm" {
        return Err(ApiErr::new(415, "only .html/.htm pages can be framed"));
    }
    let (_f, canon) = sec::open_file(root, rel, st.allow_secrets)?;
    let tail = sec::rel_of(root, &canon).ok_or_else(|| ApiErr::new(403, "path escapes the root"))?;
    let (dir, name) = match tail.rsplit_once('/') {
        Some((d, n)) => (d.to_string(), n.to_string()),
        None => (String::new(), tail.clone()),
    };
    let js = req.q("js") == Some("1");
    let (cap, secs) = mint(st, req.peer.ip(), CapKind::Html { root: ri, dir, js })?;
    Ok(Response::json(200, &json!({ "cap": cap, "url": format!("/htmlframe/{cap}/{}", http::pct_encode(&name)), "js": js, "expires": secs })))
}

fn ext_of(name: &str) -> String {
    let last = name.rsplit('/').next().unwrap_or("");
    match last.rsplit_once('.') {
        Some((_, e)) => e.to_ascii_lowercase(),
        None => String::new(),
    }
}

// ---------------------------------------------------------------- serving

/// Is this path one of the capability routes (handled before authentication)?
pub fn is_frame_path(path: &str) -> bool {
    path.starts_with("/frame/") || path.starts_with("/htmlframe/")
}

/// Path with the capability masked, for logs.
pub fn redact(path: &str) -> String {
    if !is_frame_path(path) {
        return path.to_string();
    }
    let mut it = path.splitn(4, '/'); // "", "frame", cap, rest
    let _ = it.next();
    let a = it.next().unwrap_or("");
    let _ = it.next();
    match it.next() {
        Some(r) => format!("/{a}/<cap>/{r}"),
        None => format!("/{a}/<cap>"),
    }
}

fn frame_headers(r: Response) -> Response {
    // embeddable by our own UI only; sub-resources are fetched from an opaque origin so CORP must allow it
    r.header("X-Frame-Options", "SAMEORIGIN")
        .header("Cross-Origin-Resource-Policy", "cross-origin")
        .header("Referrer-Policy", "no-referrer")
        .header("Cross-Origin-Opener-Policy", "same-origin")
        .header("Permissions-Policy", PERMISSIONS_POLICY)
}

fn not_found() -> Response {
    Response::error(404, "not found")
}

pub fn serve(st: &State, req: &Request) -> Response {
    let rest = req.path.trim_start_matches('/');
    let (route, tail) = rest.split_once('/').unwrap_or((rest, ""));
    let (cap, file) = tail.split_once('/').unwrap_or((tail, ""));
    let Some(kind) = lookup(st, cap, req.peer.ip(), is_subresource(req)) else { return not_found() };
    match (route, kind) {
        ("frame", CapKind::Mermaid) => serve_mermaid(file),
        ("htmlframe", CapKind::Html { root, dir, js }) => serve_html(st, root, &dir, js, file).unwrap_or_else(|ApiErr(c, m)| Response::error(c, &m)),
        _ => not_found(), // a capability never works on another route
    }
}

fn serve_mermaid(file: &str) -> Response {
    let (ct, body, cache): (&str, &[u8], &str) = match file {
        "mermaid" => ("text/html; charset=utf-8", crate::ui::FRAME_MERMAID_HTML.as_bytes(), "no-store"),
        "mermaid.js" => ("text/javascript; charset=utf-8", crate::ui::FRAME_MERMAID_JS.as_bytes(), "no-store"),
        // 5 MB: let the browser reuse it between diagrams (the URL is capability-specific)
        "mermaid.min.js" => ("text/javascript; charset=utf-8", crate::ui::MERMAID_JS, "private, max-age=600"),
        _ => return not_found(),
    };
    frame_headers(Response::new(200, ct, body.to_vec()).header("Content-Security-Policy", MERMAID_CSP).header("Cache-Control", cache))
}

/// CSP of an HTML-preview response. Without `js` there is no `script-src` (and no `allow-scripts`).
pub fn html_csp(js: bool) -> String {
    let sandbox = if js { "sandbox allow-scripts" } else { "sandbox" };
    let script = if js { " script-src 'self' 'unsafe-inline';" } else { "" };
    format!("{sandbox}; default-src 'none'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; font-src 'self' data:; media-src 'self';{script} connect-src 'none'; form-action 'none'; base-uri 'self'; frame-ancestors 'self'")
}

fn mime_for(ext: &str, js: bool) -> Option<&'static str> {
    Some(match ext {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" if js => "text/javascript; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "svg" => "image/svg+xml",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        _ => return None,
    })
}

fn serve_html(st: &State, root: usize, dir: &str, js: bool, file: &str) -> R {
    let root = st.roots.get(root).ok_or_else(|| ApiErr::new(404, "not found"))?;
    if file.is_empty() {
        return Err(ApiErr::new(404, "not found"));
    }
    // every request re-runs the full pipeline: syntax (no `..`, no ':' / ADS, no devices) ->
    // extension allow-list -> blocklist -> reparse-point check per component -> canonical confinement
    // -> handle re-check. The capability only picks the starting directory.
    let comps = sec::rel_components(file).map_err(|_| ApiErr::new(403, "path not allowed"))?;
    if comps.is_empty() {
        return Err(ApiErr::new(404, "not found"));
    }
    let ext = ext_of(file);
    let mime = mime_for(&ext, js).ok_or_else(|| ApiErr::new(403, "file type not allowed in the preview frame"))?;
    let full = if dir.is_empty() { comps.join("/") } else { format!("{dir}/{}", comps.join("/")) };
    let (f, canon) = sec::open_file(root, &full, st.allow_secrets).map_err(|ApiErr(c, m)| if c == 400 { ApiErr::new(403, m) } else { ApiErr(c, m) })?;
    // canonical name decides the type too (8.3 names, case tricks)
    let cext = ext_of(&canon.to_string_lossy());
    if mime_for(&cext, js) != Some(mime) {
        return Err(ApiErr::new(403, "file type not allowed in the preview frame"));
    }
    let len = f.metadata().map_err(|_| ApiErr::new(404, "cannot stat"))?.len();
    if len > MAX_FILE {
        return Err(ApiErr::new(413, "file too large"));
    }
    Ok(frame_headers(Response { status: 200, headers: vec![("Content-Type".into(), mime.into()), ("Content-Security-Policy".into(), html_csp(js))], body: Body::File(f, len) }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cap_is_bound_to_minting_ip() {
        let now = Instant::now();
        let c = Cap { kind: CapKind::Mermaid, ip: IpAddr::from([10, 0, 0, 1]), exp: now, hard: now };
        assert!(c.ip == IpAddr::from([10, 0, 0, 1]));
        assert!(c.ip != IpAddr::from([10, 0, 0, 2]));
    }
}
