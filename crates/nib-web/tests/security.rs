mod common;
use common::*;

pub fn fixture(name: &str) -> std::path::PathBuf {
    let d = tmpdir(name);
    std::fs::create_dir_all(d.join("src")).unwrap();
    std::fs::write(d.join("src/main.rs"), "fn main() {\n    println!(\"hi\");\n}\n").unwrap();
    std::fs::write(d.join("readme.md"), "# Title\n").unwrap();
    std::fs::write(d.join("pic.png"), b"\x89PNG\r\n\x1a\nfake").unwrap();
    std::fs::write(d.join(".env"), "SECRET=hunter2\n").unwrap();
    std::fs::write(d.join("server.pem"), "-----BEGIN-----\n").unwrap();
    d
}

fn cookie_of(addr: std::net::SocketAddr) -> String {
    let r = get(addr, &format!("/?t={TOKEN}"), &[]);
    assert_eq!(r.status, 302);
    r.header("set-cookie").unwrap().split(';').next().unwrap().to_string()
}

#[test]
fn auth_flow_cookie_redirect_and_headers() {
    let d = fixture("auth");
    let s = start(&d);
    let a = s.addr;
    let r = get(a, "/", &[]);
    assert_eq!(r.status, 200);
    assert!(r.header("content-type").unwrap().starts_with("text/html"));
    assert_eq!(get(a, "/health", &[]).json()["ok"], true);
    for r in [get(a, "/", &[]), get(a, "/api/info", &[]), bearer(a, "/nope", TOKEN)] {
        assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
        assert_eq!(r.header("x-frame-options"), Some("DENY"));
        assert_eq!(r.header("cache-control"), Some("no-store"));
        assert_eq!(r.header("referrer-policy"), Some("no-referrer"));
        let csp = r.header("content-security-policy").unwrap();
        for part in ["default-src 'self'", "frame-ancestors 'none'", "base-uri 'none'", "form-action 'none'"] {
            assert!(csp.contains(part), "{part} in {csp}");
        }
        assert!(r.header("access-control-allow-origin").is_none());
        assert_eq!(r.header("connection"), Some("close"));
    }
    assert_eq!(get(a, "/api/info", &[]).status, 401);
    assert_eq!(get(a, "/api/tree?root=r0", &[]).status, 401);
    assert_eq!(get(a, "/raw?root=r0&path=pic.png", &[]).status, 401);
    assert_eq!(get(a, "/?t=wrong", &[]).status, 401);
    assert_eq!(bearer(a, "/api/info", "wrong").status, 401);
    assert_eq!(get(a, "/api/info", &[("Cookie", &format!("nibsid_{}=forged", a.port()))]).status, 401);
    let r = get(a, &format!("/x?a=1&t={TOKEN}&b=2"), &[]);
    assert_eq!(r.status, 302);
    assert_eq!(r.header("location"), Some("/x?a=1&b=2"));
    let sc = r.header("set-cookie").unwrap();
    assert!(sc.starts_with(&format!("nibsid_{}=", a.port())), "{sc}");
    for attr in ["HttpOnly", "SameSite=Strict", "Path=/", "Max-Age="] {
        assert!(sc.contains(attr), "{attr} in {sc}");
    }
    assert!(!sc.contains(TOKEN));
    let cookie = cookie_of(a);
    let r = get(a, "/api/info", &[("Cookie", &cookie)]);
    assert_eq!(r.status, 200);
    assert!(!r.text().contains(TOKEN));
    assert_eq!(bearer(a, "/api/info", TOKEN).status, 200);
    s.stop();
    s.wait();
}

#[test]
fn host_origin_and_method_rules() {
    let d = fixture("host");
    let s = start(&d);
    let a = s.addr;
    let auth = format!("Bearer {TOKEN}");
    let hb = [("Authorization", auth.as_str())];
    assert_eq!(send_host(a, "GET", "/", "evil.com", &[], None).status, 403);
    assert_eq!(send_host(a, "GET", "/api/info", &format!("evil.com:{}", a.port()), &hb, None).status, 403);
    assert_eq!(send_host(a, "GET", "/health", "attacker.example", &[], None).status, 403);
    assert_eq!(send_host(a, "GET", "/api/info", &format!("localhost:{}", a.port()), &hb, None).status, 200);
    assert_eq!(send_host(a, "GET", "/api/info", "127.0.0.1:1", &hb, None).status, 403);
    assert_eq!(raw_request(a, b"GET / HTTP/1.1\r\nConnection: close\r\n\r\n").status, 403);
    assert_eq!(send(a, "PUT", "/api/info", &hb, None).status, 405);
    assert_eq!(send(a, "DELETE", "/api/info", &hb, None).status, 405);
    assert_eq!(send(a, "OPTIONS", "/api/info", &[], None).status, 405);
    let cookie = cookie_of(a);
    let body = r#"{"root":"r0","path":"x.db","sql":"select 1"}"#;
    let q = "/api/sqlite/query";
    assert_eq!(send(a, "POST", q, &[("Cookie", &cookie)], Some(body)).status, 403);
    assert_eq!(send(a, "POST", q, &[("Cookie", &cookie), ("Origin", "http://evil.com")], Some(body)).status, 403);
    assert_eq!(send(a, "POST", q, &[("Cookie", &cookie), ("Origin", "null")], Some(body)).status, 403);
    let origin = format!("http://127.0.0.1:{}", a.port());
    let r = send(a, "POST", q, &[("Cookie", &cookie), ("Origin", &origin)], Some(body));
    assert_eq!(r.status, 404, "{}", r.text());
    assert_eq!(send(a, "POST", q, &[("Cookie", &cookie), ("Origin", &origin), ("Sec-Fetch-Site", "cross-site")], Some(body)).status, 403);
    assert_eq!(send(a, "POST", q, &hb, Some(body)).status, 404);
    assert_eq!(send(a, "POST", q, &[hb[0], ("Origin", "http://evil.com")], Some(body)).status, 403);
    let pbody = r#"{"root":"r0","path":"readme.md"}"#;
    assert_eq!(send(a, "POST", "/api/preview/open", &[("Cookie", &cookie), ("Origin", &origin)], Some(pbody)).status, 403);
    assert_eq!(send(a, "POST", "/api/shutdown", &[("Cookie", &cookie), ("Origin", &origin)], Some("{}")).status, 403);
    assert!(!s.state.shutdown.load(std::sync::atomic::Ordering::Relaxed));
    let r = send(a, "POST", "/api/preview/open", &hb, Some(pbody));
    assert_eq!(r.status, 200, "{}", r.text());
    let url = r.json()["url"].as_str().unwrap().to_string();
    assert!(url.contains(&format!("t={TOKEN}")) && url.contains("readme.md"), "{url}");
    // an existing file outside the served roots
    let outside = if cfg!(windows) { r#"{"path":"C:/Windows/win.ini"}"# } else { r#"{"path":"/etc/passwd"}"# };
    assert_eq!(send(a, "POST", "/api/preview/open", &hb, Some(outside)).status, 403);
    assert_eq!(send(a, "POST", "/api/preview/open", &hb, Some(r#"{"root":"r0","path":".env"}"#)).status, 403);
    assert_eq!(send(a, "POST", "/api/shutdown", &hb, Some("{}")).status, 200);
    assert_eq!(s.wait(), "shutdown");
}

#[test]
fn lockout_after_repeated_failures() {
    let d = fixture("lock");
    let s = start(&d);
    let a = s.addr;
    for _ in 0..10 {
        assert_eq!(bearer(a, "/api/info", "bad-token-bad-token").status, 401);
    }
    let r = bearer(a, "/api/info", "bad-token-bad-token");
    assert_eq!(r.status, 429);
    assert!(r.header("retry-after").is_some());
    assert_eq!(bearer(a, "/api/info", TOKEN).status, 200);
    assert_eq!(get(a, "/", &[]).status, 200);
    s.stop();
    s.wait();
}

#[test]
fn protocol_limits() {
    let d = fixture("limits");
    let s = start(&d);
    let a = s.addr;
    let p = a.port();
    let big_header = format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nX-Pad: {}\r\n\r\n", "a".repeat(40_000));
    assert_eq!(raw_request(a, big_header.as_bytes()).status, 431);
    let r = raw_request(a, format!("POST /api/sqlite/query HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nAuthorization: Bearer {TOKEN}\r\nContent-Length: 1100000\r\n\r\nxxxx").as_bytes());
    assert_eq!(r.status, 413);
    let r = raw_request(a, format!("POST /api/x HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n").as_bytes());
    assert!(r.status == 400 || r.status == 501, "{}", r.status);
    let r = raw_request(a, format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nHost: 127.0.0.1:{p}\r\n\r\n").as_bytes());
    assert_eq!(r.status, 400);
    assert_eq!(raw_request(a, b"garbage\r\n\r\n").status, 400);
    let _stall = std::net::TcpStream::connect(a).unwrap();
    assert_eq!(get(a, "/health", &[]).status, 200);
    s.stop();
    s.wait();
}

#[test]
fn path_confinement_and_blocklist_over_http() {
    let d = fixture("conf");
    let outside = tmpdir("conf-out");
    std::fs::write(outside.join("o.txt"), "outside secret").unwrap();
    let s = start(&d);
    let a = s.addr;
    let auth = |p: &str| bearer(a, p, TOKEN);
    let file = |p: &str| auth(&format!("/api/file?root=r0&path={}", url_enc(p)));
    assert_eq!(file("src/main.rs").status, 200);
    for (p, code) in [
        ("../o.txt", 400),
        ("src/../../o.txt", 400),
        ("/etc/passwd", 400),
        ("C:/Windows/win.ini", 400),
        ("C:\\Windows\\win.ini", 400),
        ("src/main.rs::$DATA", 400),
        ("src/main.rs:stream", 400),
        ("src\\main.rs", 400),
        ("src/./main.rs", 400),
        ("nul", 400),
        ("src/CON", 400),
        (".env", 403),
        (".ENV", 403),
        ("server.pem", 403),
        (".git/config", 403),
        ("nothere.txt", 404),
    ] {
        let r = file(p);
        assert_eq!(r.status, code, "{p}: {}", r.text());
        assert!(!r.text().contains("hunter2"));
    }
    assert_eq!(auth("/api/file?root=r0&path=%2e%2e%2fo.txt").status, 400);
    assert_eq!(auth("/api/file?root=r0&path=%00").status, 400);
    assert_eq!(auth("/api/file?root=r9&path=readme.md").status, 404);
    assert!(matches!(auth("/raw?root=r0&path=.env").status, 403 | 415));
    assert_eq!(auth("/api/render?root=r0&path=.env").status, 403);
    assert!(matches!(auth("/api/diff?root=r0&path=.env").status, 400 | 403));
    assert_eq!(auth("/api/tree?root=r0&path=.git").status, 403);
    assert_eq!(auth("/api/tree?root=r0&path=..").status, 400);
    assert_eq!(auth("/api/commit?root=r0&hash=--output%3Dx").status, 400);
    assert_eq!(auth("/api/compare?rootA=r0&pathA=..%2Fo.txt&rootB=r0&pathB=readme.md").status, 400);
    assert_eq!(auth("/api/compare?rootA=r0&pathA=.env&rootB=r0&pathB=readme.md").status, 403);
    let t = auth("/api/tree?root=r0").json();
    let names: Vec<&str> = t["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"src") && names.contains(&"readme.md"));
    assert!(!names.contains(&".env") && !names.contains(&"server.pem") && !names.contains(&".git"));
    #[cfg(windows)]
    {
        let ok = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(d.join("jx")).arg(&outside).output().map(|o| o.status.success()).unwrap_or(false);
        if ok {
            assert_eq!(file("jx/o.txt").status, 403);
            assert_eq!(auth("/api/tree?root=r0&path=jx").status, 403);
            assert!(!auth("/api/search?root=r0&q=outside").text().contains("o.txt"));
        } else {
            eprintln!("junction creation unavailable, skipped");
        }
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, d.join("jx")).unwrap();
        assert_eq!(file("jx/o.txt").status, 403);
    }
    s.stop();
    s.wait();
    let _ = std::fs::remove_dir_all(&outside);
}

#[test]
fn allow_secrets_flag() {
    let d = fixture("secrets");
    let mut cfg = nib_web::Config::new(vec![d.clone()], TOKEN.into());
    cfg.allow_secrets = true;
    let s = nib_web::start(cfg).unwrap();
    let a = s.addr;
    assert_eq!(bearer(a, "/api/file?root=r0&path=.env", TOKEN).status, 200);
    assert_eq!(bearer(a, "/api/file?root=r0&path=.git%2Fconfig", TOKEN).status, 403);
    s.stop();
    s.wait();
}

#[test]
fn cookie_name_is_per_port_and_stale_cookies_do_not_lock_out() {
    let d = fixture("cookiename");
    let s = start(&d);
    let a = s.addr;
    let cookie = cookie_of(a);
    assert!(cookie.starts_with(&format!("nibsid_{}=", a.port())), "{cookie}");
    // a stale/invalid cookie many times over: 401 + cookie cleared, never a lockout
    let stale = format!("nibsid_{}=stale", a.port());
    for _ in 0..30 {
        let r = get(a, "/api/info", &[("Cookie", &stale)]);
        assert_eq!(r.status, 401);
        assert!(r.header("set-cookie").unwrap_or("").contains("Max-Age=0"));
    }
    assert_eq!(get(a, "/api/info", &[("Cookie", &cookie)]).status, 200);
    assert_eq!(bearer(a, "/api/info", TOKEN).status, 200);
    s.stop();
    s.wait();
}

#[test]
fn valid_token_accepted_while_locked_out_and_resets_failures() {
    let d = fixture("lockvalid");
    let s = start(&d);
    let a = s.addr;
    for _ in 0..10 {
        assert_eq!(bearer(a, "/api/info", "bad-token-bad-token").status, 401);
    }
    assert_eq!(bearer(a, "/api/info", "bad-token-bad-token").status, 429);
    assert_eq!(bearer(a, "/api/info", TOKEN).status, 200);
    assert_eq!(get(a, &format!("/?t={TOKEN}"), &[]).status, 302);
    // success reset the counter: ten more wrong guesses are allowed again
    for _ in 0..10 {
        assert_eq!(bearer(a, "/api/info", "bad-token-bad-token").status, 401);
    }
    s.stop();
    s.wait();
}

#[test]
fn slowloris_per_ip_cap_and_head_deadline() {
    use std::io::Read;
    let d = fixture("slow");
    let s = start(&d);
    let a = s.addr;
    let mut idle = Vec::new();
    for _ in 0..16 {
        idle.push(std::net::TcpStream::connect(a).unwrap());
    }
    std::thread::sleep(std::time::Duration::from_millis(200));
    // beyond the loopback cap the connection is dropped without being served
    let mut extra = std::net::TcpStream::connect(a).unwrap();
    extra.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
    let mut buf = [0u8; 16];
    assert!(matches!(extra.read(&mut buf), Ok(0) | Err(_)));
    // idle sockets are cut at the head deadline (3 s) and capacity returns
    let t = std::time::Instant::now();
    idle[0].set_read_timeout(Some(std::time::Duration::from_secs(6))).unwrap();
    let _ = idle[0].read(&mut buf);
    assert!(t.elapsed() < std::time::Duration::from_secs(5), "{:?}", t.elapsed());
    drop(idle);
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(get(a, "/health", &[]).status, 200);
    s.stop();
    s.wait();
}

#[test]
fn unauthenticated_post_is_rejected_before_body_is_read() {
    use std::io::{Read, Write};
    let d = fixture("nobody");
    let s = start(&d);
    let a = s.addr;
    let mut c = std::net::TcpStream::connect(a).unwrap();
    c.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
    let req = format!("POST /api/sqlite/query HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Length: 500000\r\n\r\n", a.port());
    c.write_all(req.as_bytes()).unwrap();
    let t = std::time::Instant::now();
    let mut out = Vec::new();
    let _ = c.read_to_end(&mut out);
    assert!(String::from_utf8_lossy(&out).starts_with("HTTP/1.1 401"), "{}", String::from_utf8_lossy(&out));
    assert!(t.elapsed() < std::time::Duration::from_secs(2));
    s.stop();
    s.wait();
}

#[test]
fn redirect_cannot_become_open_redirect() {
    let d = fixture("redir");
    let s = start(&d);
    let a = s.addr;
    for p in [format!("//evil.example/x?t={TOKEN}"), format!("/%2F%2Fevil.example/?t={TOKEN}"), format!("/%5Cevil.example?t={TOKEN}"), format!("///evil.example?%74={TOKEN}")] {
        let r = get(a, &p, &[]);
        if r.status == 302 {
            let l = r.header("location").unwrap();
            assert!(l.starts_with('/') && !l.starts_with("//") && !l.contains('\\') && !l.to_lowercase().contains("%5c"),"{p} -> {l}");
            assert!(!l.contains(TOKEN));
        }
    }
    s.stop();
    s.wait();
}

#[test]
fn extended_blocklist_over_http() {
    let d = fixture("blocklist2");
    for n in [".git-credentials", ".pgpass", "x.tfstate", "x.tfstate.backup", "secrets.json", "terraform.tfvars", "a.keystore", "b.jks", ".vault-token", "c.kdb", "id_dsa", "id_ecdsa.pub", "kubeconfig", ".htpasswd", "UPPER.TFSTATE"] {
        std::fs::write(d.join(n), "SECRETDATA").unwrap();
    }
    std::fs::create_dir_all(d.join(".docker")).unwrap();
    std::fs::write(d.join(".docker/config.json"), "SECRETDATA").unwrap();
    std::fs::create_dir_all(d.join(".config/gh")).unwrap();
    std::fs::write(d.join(".config/gh/hosts.yml"), "SECRETDATA").unwrap();
    let s = start(&d);
    let a = s.addr;
    for n in [".git-credentials", ".pgpass", "x.tfstate", "x.tfstate.backup", "secrets.json", "terraform.tfvars", "a.keystore", "b.jks", ".vault-token", "c.kdb", "id_dsa", "id_ecdsa.pub", "kubeconfig", ".htpasswd", "UPPER.TFSTATE", ".docker/config.json", ".config/gh/hosts.yml"] {
        let r = bearer(a, &format!("/api/file?root=r0&path={}", url_enc(n)), TOKEN);
        assert!(r.status == 403 || r.status == 404, "{n}: {}", r.status);
        assert!(!r.text().contains("SECRETDATA"), "{n}");
    }
    let t = bearer(a, "/api/tree?root=r0&path=.config", TOKEN);
    assert!(!t.text().contains("hosts.yml") && !t.text().contains("\"gh\""));
    s.stop();
    s.wait();
}

#[test]
fn health_reports_instance_nonce() {
    let d = fixture("instance");
    let s = start(&d);
    let a = s.addr;
    let i1 = get(a, "/health", &[]).json()["instance"].as_str().unwrap().to_string();
    assert!(i1.len() >= 16);
    let s2 = start(&d);
    let i2 = get(s2.addr, "/health", &[]).json()["instance"].as_str().unwrap().to_string();
    assert_ne!(i1, i2);
    s.stop();
    s.wait();
    s2.stop();
    s2.wait();
}
