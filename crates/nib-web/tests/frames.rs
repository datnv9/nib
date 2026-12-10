//! Sandboxed frames: capability lifecycle, exact CSP headers, confinement through /htmlframe,
//! static checks of the mermaid frame protocol.
mod common;
use common::*;
use std::net::SocketAddr;
use std::time::Duration;

fn cookie_of(addr: SocketAddr) -> String {
    let r = get(addr, &format!("/?t={TOKEN}"), &[]);
    assert_eq!(r.status, 302);
    r.header("set-cookie").unwrap().split(';').next().unwrap().to_string()
}

fn origin(a: SocketAddr) -> String {
    format!("http://127.0.0.1:{}", a.port())
}

fn mint_mermaid(a: SocketAddr, cookie: &str) -> String {
    let o = origin(a);
    let r = send(a, "POST", "/api/frame-cap", &[("Cookie", cookie), ("Origin", &o), ("Content-Type", "application/json")], Some(r#"{"kind":"mermaid"}"#));
    assert_eq!(r.status, 200, "{}", r.text());
    let j = r.json();
    let cap = j["cap"].as_str().unwrap().to_string();
    assert_eq!(cap.len(), 32);
    assert!(cap.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(j["url"], format!("/frame/{cap}/mermaid"));
    cap
}

fn mint_html(a: SocketAddr, cookie: &str, path: &str, js: bool) -> Resp {
    get(a, &format!("/api/frame-cap?kind=html&root=r0&path={}&js={}", url_enc(path), js as u8), &[("Cookie", cookie)])
}

fn html_cap(a: SocketAddr, cookie: &str, path: &str, js: bool) -> String {
    let r = mint_html(a, cookie, path, js);
    assert_eq!(r.status, 200, "{}", r.text());
    let j = r.json();
    let cap = j["cap"].as_str().unwrap().to_string();
    assert_eq!(j["js"], js);
    assert!(j["url"].as_str().unwrap().starts_with(&format!("/htmlframe/{cap}/")));
    cap
}

fn site(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let d = tmpdir(name);
    let sub = d.join("sub");
    std::fs::create_dir_all(sub.join("img")).unwrap();
    std::fs::create_dir_all(d.join("other")).unwrap();
    std::fs::write(sub.join("page.html"), "<html><body><p>hi</p></body></html>").unwrap();
    std::fs::write(sub.join("style.css"), "p{color:red}").unwrap();
    std::fs::write(sub.join("app.js"), "document.title='x'").unwrap();
    std::fs::write(sub.join("data.json"), "{}").unwrap();
    std::fs::write(sub.join("img/a.png"), b"\x89PNG\r\n\x1a\nfake").unwrap();
    std::fs::write(sub.join("notes.txt"), "plain").unwrap();
    std::fs::write(sub.join("tool.exe"), "MZ").unwrap();
    std::fs::write(sub.join("main.rs"), "fn main(){}").unwrap();
    std::fs::write(sub.join(".env"), "SECRET=1").unwrap();
    std::fs::write(sub.join(".env.txt"), "SECRET=1").unwrap();
    std::fs::write(sub.join("credentials.txt"), "SECRET=1").unwrap();
    std::fs::write(sub.join("key.pem"), "x").unwrap();
    std::fs::write(sub.join(".env.html"), "<p>x</p>").unwrap();
    std::fs::write(d.join("top.png"), b"\x89PNG\r\n\x1a\nfake").unwrap();
    std::fs::write(d.join("top.txt"), "above").unwrap();
    std::fs::write(d.join("other/a.txt"), "sibling").unwrap();
    std::fs::write(d.join("readme.md"), "# t\n").unwrap();
    (d, sub)
}

const HTML_CSP_NOJS: &str = "sandbox; default-src 'none'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; font-src 'self' data:; media-src 'self'; connect-src 'none'; form-action 'none'; base-uri 'self'; frame-ancestors 'self'";
const HTML_CSP_JS: &str = "sandbox allow-scripts; default-src 'none'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; font-src 'self' data:; media-src 'self'; script-src 'self' 'unsafe-inline'; connect-src 'none'; form-action 'none'; base-uri 'self'; frame-ancestors 'self'";
const MERMAID_CSP: &str = "sandbox allow-scripts; default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; img-src data:; font-src data:; connect-src 'none'; frame-ancestors 'self'; base-uri 'none'; form-action 'none'";

#[test]
fn mermaid_cap_lifecycle_headers_and_scope() {
    let (d, _) = site("fm1");
    let s = start(&d);
    let a = s.addr;
    let cookie = cookie_of(a);
    let o = origin(a);

    // minting needs auth, a JSON body of the right kind and a matching Origin
    let post = |hdrs: &[(&str, &str)], body: &str| send(a, "POST", "/api/frame-cap", hdrs, Some(body));
    assert_eq!(post(&[("Origin", &o)], r#"{"kind":"mermaid"}"#).status, 401);
    assert_eq!(post(&[("Cookie", &cookie)], r#"{"kind":"mermaid"}"#).status, 403, "cookie auth needs an Origin");
    assert_eq!(post(&[("Cookie", &cookie), ("Origin", "http://evil.example")], r#"{"kind":"mermaid"}"#).status, 403);
    assert_eq!(post(&[("Cookie", &cookie), ("Origin", &o)], r#"{"kind":"html"}"#).status, 400);
    assert_eq!(post(&[("Cookie", &cookie), ("Origin", &o)], r#"{"kind":"api"}"#).status, 400);
    assert_eq!(post(&[("Cookie", &cookie), ("Origin", &o)], "nope").status, 400);
    assert_eq!(get(a, "/api/frame-cap?kind=mermaid", &[("Cookie", &cookie)]).status, 400, "GET only mints html caps");
    let b = send(a, "POST", "/api/frame-cap", &[("Authorization", &format!("Bearer {TOKEN}"))], Some(r#"{"kind":"mermaid"}"#));
    assert_eq!(b.status, 200, "bearer without Origin is allowed");

    let cap = mint_mermaid(a, &cookie);
    assert_ne!(cap, mint_mermaid(a, &cookie));

    // the capability is the only credential: no cookie, no bearer
    let page = get(a, &format!("/frame/{cap}/mermaid"), &[]);
    assert_eq!(page.status, 200);
    assert_eq!(page.header("content-type"), Some("text/html; charset=utf-8"));
    assert_eq!(page.header("content-security-policy"), Some(MERMAID_CSP));
    assert_eq!(page.header("x-frame-options"), Some("SAMEORIGIN"));
    assert_eq!(page.header("cross-origin-resource-policy"), Some("cross-origin"));
    assert_eq!(page.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(page.header("referrer-policy"), Some("no-referrer"));
    assert!(page.text().contains("mermaid.min.js") && page.text().contains("mermaid.js"));
    assert!(!page.text().contains("<script>"), "no inline script");

    let js = get(a, &format!("/frame/{cap}/mermaid.js"), &[]);
    assert_eq!(js.status, 200);
    assert!(js.header("content-type").unwrap().starts_with("text/javascript"));
    assert_eq!(js.header("content-security-policy"), Some(MERMAID_CSP));
    let vendor = get(a, &format!("/frame/{cap}/mermaid.min.js"), &[]);
    assert_eq!(vendor.status, 200);
    assert!(vendor.body.len() > 1_000_000, "vendored mermaid is served ({} bytes)", vendor.body.len());
    assert!(vendor.header("content-type").unwrap().starts_with("text/javascript"));
    assert_eq!(vendor.header("content-security-policy"), Some(MERMAID_CSP));
    assert_eq!(vendor.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(vendor.header("cross-origin-resource-policy"), Some("cross-origin"));
    assert_eq!(vendor.header("access-control-allow-origin"), None);

    // unknown things are 404; nothing else is reachable through the frame route
    for p in [format!("/frame/{cap}/other"), format!("/frame/{cap}/"), format!("/frame/{cap}/../api/info"), format!("/frame/{cap}/mermaid/x"), "/frame/mermaid".into(), "/frame/".into(), "/frame".into(), format!("/frame/{}/mermaid", "0".repeat(32)), "/frame/xyz/mermaid.js".into(), "/vendor/mermaid.min.js".into()] {
        let r = get(a, &p, &[]);
        assert!(r.status == 404 || r.status == 401, "{p} -> {}", r.status);
        assert!(!r.text().contains("mermaid.initialize"));
    }
    // the main shell keeps its strict headers
    let shell = get(a, "/", &[]);
    assert_eq!(shell.header("x-frame-options"), Some("DENY"));
    assert!(shell.header("content-security-policy").unwrap().contains("frame-ancestors 'none'"));

    // a mermaid capability is not valid for anything else
    assert_eq!(get(a, &format!("/htmlframe/{cap}/page.html"), &[]).status, 404);
    for r in [
        get(a, "/api/info", &[("Authorization", &format!("Bearer {cap}"))]),
        get(a, "/api/info", &[("Cookie", &format!("nibsid_{}={cap}", a.port()))]),
        get(a, &format!("/api/info?t={cap}"), &[]),
        get(a, &format!("/api/tree?root=r0&cap={cap}"), &[]),
        get(a, &format!("/raw?root=r0&path=top.png&cap={cap}"), &[]),
    ] {
        assert!(r.status == 401, "cap accepted as credential: {}", r.status);
    }
    s.stop();
    s.wait();
}

#[test]
fn caps_expire_html_caps_slide_and_are_memory_only() {
    let (d, _) = site("fm2");
    let mut cfg = nib_web::Config::new(vec![d.clone()], TOKEN.to_string());
    cfg.ttl = Some(Duration::from_secs(120));
    cfg.cap_ttl = Duration::from_secs(4); // generous: slow CI runners (macOS) take ~0.2 s a request
    let s = nib_web::start(cfg).unwrap();
    let a = s.addr;
    let cookie = cookie_of(a);
    let m = mint_mermaid(a, &cookie);
    let h = html_cap(a, &cookie, "sub/page.html", false);
    let nav = html_cap(a, &cookie, "sub/page.html", false);
    assert_eq!(get(a, &format!("/frame/{m}/mermaid"), &[]).status, 200);
    std::thread::sleep(Duration::from_millis(2600));
    assert_eq!(get(a, &format!("/htmlframe/{h}/page.html"), &[("Sec-Fetch-Dest", "image")]).status, 200);
    // navigations (document/iframe) and header-less requests never renew a capability
    assert_eq!(get(a, &format!("/htmlframe/{nav}/page.html"), &[("Sec-Fetch-Dest", "iframe")]).status, 200);
    assert_eq!(get(a, &format!("/htmlframe/{nav}/page.html"), &[("Sec-Fetch-Dest", "document")]).status, 200);
    assert_eq!(get(a, &format!("/htmlframe/{nav}/page.html"), &[]).status, 200);
    std::thread::sleep(Duration::from_millis(2600));
    // mermaid: fixed 4 s lifetime -> gone; html: renewed by the request above -> alive
    assert_eq!(get(a, &format!("/frame/{m}/mermaid"), &[]).status, 404, "expired");
    assert_eq!(get(a, &format!("/htmlframe/{h}/page.html"), &[]).status, 200, "sliding");
    assert_eq!(get(a, &format!("/htmlframe/{nav}/page.html"), &[]).status, 404, "navigation does not slide");
    std::thread::sleep(Duration::from_millis(4800));
    assert_eq!(get(a, &format!("/htmlframe/{h}/page.html"), &[]).status, 404, "expired when unused");
    s.stop();
    s.wait();
    // a restarted server knows no capability
    let s2 = start(&d);
    assert_eq!(get(s2.addr, &format!("/htmlframe/{h}/page.html"), &[]).status, 404);
    s2.stop();
    s2.wait();
}

#[test]
fn html_frame_headers_scripts_and_scope() {
    let (d, _sub) = site("fm3");
    let s = start(&d);
    let a = s.addr;
    let cookie = cookie_of(a);

    // minting requires auth and a real html page
    assert_eq!(get(a, "/api/frame-cap?kind=html&root=r0&path=sub%2Fpage.html&js=0", &[]).status, 401);
    assert_eq!(mint_html(a, &cookie, "readme.md", false).status, 415);
    assert_eq!(mint_html(a, &cookie, "sub/main.rs", false).status, 415);
    assert_eq!(mint_html(a, &cookie, "sub/missing.html", false).status, 404);
    assert_eq!(mint_html(a, &cookie, "sub/.env.html", false).status, 403, "blocklist applies when minting");
    assert_eq!(mint_html(a, &cookie, "../x.html", false).status, 400);
    assert_eq!(mint_html(a, &cookie, "sub/page.html:evil.html", false).status, 400);
    assert_eq!(get(a, "/api/frame-cap?kind=html&root=r9&path=sub%2Fpage.html", &[("Cookie", &cookie)]).status, 404);
    assert_eq!(get(a, "/api/frame-cap?kind=svg&root=r0&path=sub%2Fpage.html", &[("Cookie", &cookie)]).status, 400);

    // ---- scripts off (default)
    let off = html_cap(a, &cookie, "sub/page.html", false);
    let p = get(a, &format!("/htmlframe/{off}/page.html"), &[]);
    assert_eq!(p.status, 200);
    assert_eq!(p.header("content-security-policy"), Some(HTML_CSP_NOJS));
    assert!(!p.header("content-security-policy").unwrap().contains("script-src"), "script-less default");
    assert!(!p.header("content-security-policy").unwrap().contains("allow-scripts"));
    assert_eq!(p.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(p.header("x-frame-options"), Some("SAMEORIGIN"));
    assert_eq!(p.header("cross-origin-resource-policy"), Some("cross-origin"));
    assert_eq!(p.header("cross-origin-opener-policy"), Some("same-origin"));
    assert_eq!(p.header("referrer-policy"), Some("no-referrer"));
    let pp = p.header("permissions-policy").unwrap();
    assert!(pp.contains("camera=()") && pp.contains("microphone=()") && pp.contains("geolocation=()") && pp.contains("display-capture=()") && pp.contains("usb=()"));
    assert_eq!(p.header("content-type"), Some("text/html; charset=utf-8"));
    assert_eq!(p.text(), "<html><body><p>hi</p></body></html>");
    assert_eq!(get(a, &format!("/htmlframe/{off}/style.css"), &[]).header("content-type"), Some("text/css; charset=utf-8"));
    assert_eq!(get(a, &format!("/htmlframe/{off}/img/a.png"), &[]).header("content-type"), Some("image/png"));
    assert_eq!(get(a, &format!("/htmlframe/{off}/notes.txt"), &[]).status, 200);
    assert_eq!(get(a, &format!("/htmlframe/{off}/app.js"), &[]).status, 403, "js files need the scripts flag");
    assert_eq!(get(a, &format!("/htmlframe/{off}/data.json"), &[]).status, 403);

    // ---- scripts on
    let on = html_cap(a, &cookie, "sub/page.html", true);
    let p = get(a, &format!("/htmlframe/{on}/page.html"), &[]);
    assert_eq!(p.header("content-security-policy"), Some(HTML_CSP_JS));
    let j = get(a, &format!("/htmlframe/{on}/app.js"), &[]);
    assert_eq!(j.status, 200);
    assert_eq!(j.header("content-type"), Some("text/javascript; charset=utf-8"));
    assert_eq!(j.header("content-security-policy"), Some(HTML_CSP_JS));
    assert_eq!(get(a, &format!("/htmlframe/{on}/data.json"), &[]).status, 403, "json is not in the allow-list");

    // ---- allow-list and blocklist
    for f in ["tool.exe", "main.rs", ".env", ".env.txt", "credentials.txt", "key.pem", ".env.html", "page.html:stream", "page.html::$DATA", "nul.txt", "page.html.", "a%5Cb.txt"] {
        let r = get(a, &format!("/htmlframe/{on}/{}", url_enc(f)), &[]);
        assert!(r.status == 403 || r.status == 404, "{f} -> {}", r.status);
        assert!(r.status != 200);
        assert!(!r.text().contains("SECRET"));
    }
    for f in ["tool.exe", "main.rs", ".env", ".env.txt", "credentials.txt", "key.pem"] {
        assert_eq!(get(a, &format!("/htmlframe/{on}/{f}"), &[]).status, 403, "{f}");
    }

    // ---- confinement: the capability's directory subtree only
    for f in ["../top.png", "..%2Ftop.png", "%2e%2e/top.png", "img/../../top.png", "../other/a.txt", "..%5Ctop.png", "%2e%2e%2f%2e%2e%2ftop.txt", "/top.png", "C:/Windows/win.ini", "..", "."] {
        let r = get(a, &format!("/htmlframe/{on}/{f}"), &[]);
        assert!(r.status == 403 || r.status == 404 || r.status == 400, "{f} -> {}", r.status);
        assert!(!r.text().contains("above") && !r.text().contains("sibling") && !r.body.starts_with(b"\x89PNG"), "{f} leaked");
    }
    assert_eq!(get(a, &format!("/htmlframe/{on}/../top.png"), &[]).status, 403);
    assert_eq!(get(a, &format!("/htmlframe/{on}/"), &[]).status, 404);
    assert_eq!(get(a, &format!("/htmlframe/{on}"), &[]).status, 404);
    assert_eq!(get(a, &format!("/htmlframe/{on}/img"), &[]).status, 403);
    assert_eq!(get(a, &format!("/htmlframe/{on}/missing.css"), &[]).status, 404);

    // a cap for one folder cannot reach a sibling folder's page by name
    let other = html_cap(a, &cookie, "sub/page.html", false);
    assert_ne!(other, on);
    assert_eq!(get(a, &format!("/htmlframe/{other}/other/a.txt"), &[]).status, 404);

    // html caps are not valid on the mermaid route, nor without a cap
    assert_eq!(get(a, &format!("/frame/{on}/mermaid"), &[]).status, 404);
    assert_eq!(get(a, "/htmlframe/nocap/page.html", &[]).status, 404);
    assert_eq!(get(a, "/htmlframe/page.html", &[]).status, 404);
    assert_eq!(get(a, &format!("/htmlframe/{on}/page.html"), &[("Cookie", "nibsid_x=1")]).status, 200, "cookie is irrelevant");
    // POST is not served by the frame routes
    assert_eq!(send(a, "POST", &format!("/htmlframe/{on}/page.html"), &[], Some("")).status, 401);
    s.stop();
    s.wait();
}

#[test]
fn html_frame_junction_and_symlink_are_refused() {
    let (d, sub) = site("fm4");
    let outside = tmpdir("fm4-out");
    std::fs::write(outside.join("o.txt"), "outside-secret").unwrap();
    let s = start(&d);
    let a = s.addr;
    let cookie = cookie_of(a);
    let cap = html_cap(a, &cookie, "sub/page.html", true);
    let mut made = false;
    #[cfg(windows)]
    {
        made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(sub.join("jx")).arg(&outside).output().map(|o| o.status.success()).unwrap_or(false);
    }
    #[cfg(unix)]
    {
        made = std::os::unix::fs::symlink(&outside, sub.join("jx")).is_ok();
    }
    if made {
        let r = get(a, &format!("/htmlframe/{cap}/jx/o.txt"), &[]);
        assert_eq!(r.status, 403);
        assert!(!r.text().contains("outside-secret"));
        // a page that is itself behind a link cannot even get a capability
        std::fs::write(outside.join("p.html"), "<p>x</p>").unwrap();
        assert_eq!(mint_html(a, &cookie, "sub/jx/p.html", false).status, 403);
    } else {
        eprintln!("link creation unavailable, skipped");
    }
    s.stop();
    s.wait();
    let _ = std::fs::remove_dir_all(&outside);
}

#[test]
fn secrets_flag_does_not_open_git_internals_and_logs_hide_caps() {
    let (d, sub) = site("fm5");
    std::fs::create_dir_all(sub.join(".git")).unwrap();
    std::fs::write(sub.join(".git/notes.txt"), "gitsecret").unwrap();
    let mut cfg = nib_web::Config::new(vec![d.clone()], TOKEN.to_string());
    cfg.allow_secrets = true;
    cfg.ttl = Some(Duration::from_secs(120));
    let logf = d.join("web.log");
    cfg.log = Some(logf.clone());
    let s = nib_web::start(cfg).unwrap();
    let a = s.addr;
    let cookie = cookie_of(a);
    let cap = html_cap(a, &cookie, "sub/page.html", false);
    assert_eq!(get(a, &format!("/htmlframe/{cap}/.git/notes.txt"), &[]).status, 403);
    assert_eq!(get(a, &format!("/htmlframe/{cap}/.env.txt"), &[]).status, 200, "explicit opt-in still applies");
    s.stop();
    s.wait();
    let log = std::fs::read_to_string(&logf).unwrap_or_default();
    assert!(log.contains("/htmlframe/<cap>/"), "{log}");
    assert!(!log.contains(&cap), "capability must not be logged");
}

// ---------------------------------------------------------------- static protocol check (no browser)

fn asset(p: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets").join(p)).unwrap()
}

#[test]
fn mermaid_frame_protocol_static_check() {
    let js = asset("frame/mermaid.js");
    for needle in ["ev.source !== parentWin", "securityLevel: 'strict'", "startOnLoad: false", "100 * 1024", "WATCHDOG_MS = 10000", "typeof d.src !== 'string'", "theme: theme", "post({ id: id, ok: true, height:", "ok: false", "error:"] {
        assert!(js.contains(needle), "frame js lacks `{needle}`");
    }
    assert!(!js.contains("eval(") && !js.contains("fetch(") && !js.contains("XMLHttpRequest") && !js.contains("WebSocket"));
    assert!(js.len() < 4096);
    let html = asset("frame/mermaid.html");
    assert!(html.contains(r#"<script src="mermaid.min.js"></script>"#) && html.contains(r#"<script src="mermaid.js"></script>"#));
    assert!(!html.contains("<script>") && !html.contains(" onload=") && !html.contains("http://") && !html.contains("https://"));

    // parent side: sandbox without same-origin, sender check, capability minted before the frame is built
    let app = asset("app.js");
    assert!(app.contains("sandbox: 'allow-scripts', referrerpolicy: 'no-referrer', loading: 'lazy'"));
    assert!(app.contains("ev.source !== w.win()"));
    assert!(app.contains("'/api/frame-cap', null, { kind: 'mermaid' }"));
    assert!(!app.contains("allow-same-origin") && !app.contains("allow-top-navigation") && !app.contains("allow-popups") && !app.contains("allow-forms") && !app.contains("allow-downloads"));
    assert!(app.contains("sandbox: js ? 'allow-scripts' : ''"));
    assert!(!app.contains("innerHTML"));
    assert!(!app.contains("window.open"));

    // vendored library is accompanied by its licence and a provenance note
    let note = asset("vendor/THIRD-PARTY.md");
    for needle in ["mermaid", "12.", "sha512-", "registry.npmjs.org", "MIT"] {
        assert!(note.contains(needle), "{needle}");
    }
    assert!(asset("vendor/LICENSE-mermaid").contains("MIT License"));
    assert!(std::fs::metadata(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/vendor/mermaid.min.js")).unwrap().len() > 1_000_000);
}
