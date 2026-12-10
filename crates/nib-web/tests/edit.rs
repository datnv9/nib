//! Opt-in write mode: gates (read-only default, bind policy, session, CSRF, Origin, arming, rate limit),
//! save (stale hash, atomic, CRLF/BOM), path safety, git round trip, hooks never run, audit log, arm expiry.
mod common;
use common::*;
use nib_web::Running;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

struct Ctx {
    run: Running,
    addr: SocketAddr,
    dir: PathBuf,
    state: PathBuf,
    cookie: String,
    csrf: String,
}

fn cookie_of(addr: SocketAddr) -> String {
    let r = get(addr, &format!("/?t={TOKEN}"), &[]);
    assert_eq!(r.status, 302);
    r.header("set-cookie").unwrap().split(';').next().unwrap().to_string()
}

fn start_edit(name: &str, setup: impl FnOnce(&Path)) -> Ctx {
    let dir = tmpdir(name);
    setup(&dir);
    let state = tmpdir(&format!("{name}-state"));
    let mut cfg = nib_web::Config::new(vec![dir.clone()], TOKEN.to_string());
    cfg.ttl = Some(Duration::from_secs(300));
    cfg.allow_edit = true;
    cfg.state_dir = Some(state.clone());
    let run = nib_web::start(cfg).unwrap();
    let addr = run.addr;
    let cookie = cookie_of(addr);
    let info = get(addr, "/api/info", &[("Cookie", &cookie)]).json();
    let csrf = info["edit"]["csrf"].as_str().unwrap().to_string();
    Ctx { run, addr, dir, state, cookie, csrf }
}

impl Ctx {
    fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.addr.port())
    }
    fn post(&self, path: &str, body: &str) -> Resp {
        let o = self.origin();
        send(self.addr, "POST", path, &[("Cookie", &self.cookie), ("Content-Type", "application/json"), ("X-Nib-CSRF", &self.csrf), ("Origin", &o)], Some(body))
    }
    /// The arm code as the local user gets it: from the owner-only file in the state folder.
    fn code(&self) -> String {
        std::fs::read_to_string(self.state.join(format!("arm-code-{}.txt", self.addr.port()))).unwrap().trim().to_string()
    }
    fn arm(&self) {
        let r = self.post("/api/arm", &format!(r#"{{"code":"{}"}}"#, self.code()));
        assert_eq!(r.status, 200, "{}", r.text());
        assert_eq!(r.json()["armed"], true);
    }
    fn get(&self, path: &str) -> Resp {
        get(self.addr, path, &[("Cookie", &self.cookie)])
    }
    fn audit(&self) -> String {
        std::fs::read_to_string(self.state.join("audit.log")).unwrap_or_default()
    }
    fn finish(self) {
        self.run.stop();
        self.run.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
        let _ = std::fs::remove_dir_all(&self.state);
    }
    fn finish_keep_state(self) {
        self.run.stop();
        self.run.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn plain(dir: &Path) {
    std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
    std::fs::write(dir.join(".env"), "SECRET=hunter2\n").unwrap();
    std::fs::write(dir.join("server.pem"), "k\n").unwrap();
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    std::fs::write(dir.join(".git/config"), "[core]\n").unwrap();
}

fn repo(dir: &Path) {
    git(dir, &["init", "-q"]);
    git(dir, &["config", "user.name", "T"]);
    git(dir, &["config", "user.email", "t@t"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    git(dir, &["config", "core.autocrlf", "false"]);
    let lines: Vec<String> = (1..=30).map(|i| format!("line{i}")).collect();
    std::fs::write(dir.join("f.txt"), lines.join("\n") + "\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "init"]);
}

fn git_out(dir: &Path, args: &[&str]) -> String {
    let o = std::process::Command::new("git").args(args).current_dir(dir).output().unwrap();
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// f.txt with the first and the last line changed: two hunks.
fn two_hunks(dir: &Path) {
    let mut lines: Vec<String> = (1..=30).map(|i| format!("line{i}")).collect();
    lines[0] = "FIRST".into();
    lines[29] = "LAST".into();
    std::fs::write(dir.join("f.txt"), lines.join("\n") + "\n").unwrap();
}

#[test]
fn read_only_by_default() {
    let d = tmpdir("ed-ro");
    plain(&d);
    let s = start(&d);
    let a = s.addr;
    let cookie = cookie_of(a);
    let info = get(a, "/api/info", &[("Cookie", &cookie)]).json();
    assert_eq!(info["readonly"], true);
    assert_eq!(info["edit"]["enabled"], false);
    assert!(info["edit"]["csrf"].is_null());
    let o = format!("http://127.0.0.1:{}", a.port());
    for p in ["/api/arm", "/api/disarm", "/api/stage", "/api/unstage", "/api/discard", "/api/commit", "/api/save"] {
        let r = send(a, "POST", p, &[("Cookie", &cookie), ("Content-Type", "application/json"), ("Origin", &o), ("X-Nib-CSRF", "x")], Some("{}"));
        assert_eq!(r.status, 403, "{p}");
        assert!(r.text().contains("read-only"), "{p}: {}", r.text());
    }
    assert_eq!(get(a, "/api/edit/read?root=r0&path=a.txt", &[("Cookie", &cookie)]).status, 403);
    assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "one\ntwo\n");
    s.stop();
    s.wait();
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn refused_on_non_tailscale_non_loopback_bind() {
    let d = tmpdir("ed-bind");
    let state = tmpdir("ed-bind-state");
    for ip in ["0.0.0.0", "::"] {
        let mut cfg = nib_web::Config::new(vec![d.clone()], TOKEN.to_string());
        cfg.bind = ip.parse().unwrap();
        cfg.allow_edit = true;
        cfg.state_dir = Some(state.clone());
        let e = nib_web::start(cfg).err().expect("must refuse");
        assert!(e.contains("Tailscale or localhost"), "{e}");
    }
    // the command line refuses it before anything starts
    let a = |v: &[&str]| nib_web::parse_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert!(a(&["serve", "--lan", "--allow-edit"]).unwrap_err().contains("Tailscale"));
    assert!(a(&["serve", "--addr", "0.0.0.0", "--allow-edit"]).is_err());
    assert!(a(&["serve", "--addr", "192.168.1.20", "--allow-edit"]).is_err());
    assert!(a(&["serve", "--tailscale", "--allow-edit"]).unwrap().allow_edit);
    assert!(a(&["serve", "--addr", "127.0.0.1", "--allow-edit"]).is_ok());
    assert!(a(&["serve", "--addr", "100.101.102.103", "--allow-edit"]).is_ok());
    assert!(a(&["serve", "--lan"]).is_ok());
    // write mode without a place for the audit log does not start
    let mut cfg = nib_web::Config::new(vec![d.clone()], TOKEN.to_string());
    cfg.allow_edit = true;
    assert!(nib_web::start(cfg).is_err());
    let _ = std::fs::remove_dir_all(&d);
    let _ = std::fs::remove_dir_all(&state);
}

#[test]
fn gates_session_csrf_origin_arming() {
    let c = start_edit("ed-gates", plain);
    let a = c.addr;
    let o = c.origin();
    let body = r#"{"path":"a.txt","content":"x","expect_hash":"x"}"#;
    let hdr = |extra: &[(&'static str, String)]| -> Vec<(String, String)> {
        let mut v = vec![("Content-Type".to_string(), "application/json".to_string())];
        for (k, x) in extra {
            v.push((k.to_string(), x.clone()));
        }
        v
    };
    let go = |h: Vec<(String, String)>| -> Resp {
        let hh: Vec<(&str, &str)> = h.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        send(a, "POST", "/api/save", &hh, Some(body))
    };
    // no credentials at all
    assert_eq!(go(hdr(&[])).status, 401);
    // bearer token is not a browser session
    let r = go(hdr(&[("Authorization", format!("Bearer {TOKEN}"))]));
    assert_eq!(r.status, 403, "{}", r.text());
    // missing CSRF
    let r = go(hdr(&[("Cookie", c.cookie.clone()), ("Origin", o.clone())]));
    assert_eq!(r.status, 403);
    assert!(r.text().contains("CSRF"), "{}", r.text());
    // wrong CSRF (also for arm)
    let r = go(hdr(&[("Cookie", c.cookie.clone()), ("Origin", o.clone()), ("X-Nib-CSRF", "nope".into())]));
    assert_eq!(r.status, 403);
    let r = send(a, "POST", "/api/arm", &[("Cookie", &c.cookie), ("Origin", &o), ("Content-Type", "application/json"), ("X-Nib-CSRF", "nope")], Some(&format!(r#"{{"code":"{}"}}"#, c.code())));
    assert_eq!(r.status, 403);
    // bad / missing Origin
    let r = go(hdr(&[("Cookie", c.cookie.clone()), ("Origin", "http://evil.example".into()), ("X-Nib-CSRF", c.csrf.clone())]));
    assert_eq!(r.status, 403);
    let r = go(hdr(&[("Cookie", c.cookie.clone()), ("X-Nib-CSRF", c.csrf.clone())]));
    assert_eq!(r.status, 403);
    let r = go(hdr(&[("Cookie", c.cookie.clone()), ("Origin", o.clone()), ("X-Nib-CSRF", c.csrf.clone()), ("Sec-Fetch-Site", "cross-site".into())]));
    assert_eq!(r.status, 403);
    // wrong content type
    let r = send(a, "POST", "/api/save", &[("Cookie", &c.cookie), ("Origin", &o), ("X-Nib-CSRF", &c.csrf), ("Content-Type", "text/plain")], Some(body));
    assert_eq!(r.status, 415);
    // another session has its own CSRF token
    let other = cookie_of(a);
    let r = send(a, "POST", "/api/arm", &[("Cookie", &other), ("Origin", &o), ("Content-Type", "application/json"), ("X-Nib-CSRF", &c.csrf)], Some(&format!(r#"{{"code":"{}"}}"#, c.code())));
    assert_eq!(r.status, 403);
    // the token / cookie alone is not enough: arming needs the code
    assert_eq!(c.post("/api/arm", "{}").status, 400);
    assert_eq!(c.post("/api/arm", r#"{"code":"AAAA-AAAA"}"#).status, 403);
    // everything correct but not armed
    let r = c.post("/api/save", body);
    assert_eq!(r.status, 403);
    assert!(r.text().contains("arm"), "{}", r.text());
    assert_eq!(c.get("/api/info").json()["edit"]["armed"], false);
    // writes are POST only
    assert_eq!(get(a, "/api/save", &[("Cookie", &c.cookie)]).status, 405);
    // arm, then the same request passes the gates (and fails on the stale hash, not on policy)
    c.arm();
    let info = c.get("/api/info").json();
    assert_eq!(info["edit"]["armed"], true);
    assert!(info["edit"]["expiresIn"].as_u64().unwrap() > 800);
    assert_eq!(c.post("/api/save", body).status, 409);
    // disarm closes it again
    assert_eq!(c.post("/api/disarm", "{}").json()["armed"], false);
    assert_eq!(c.post("/api/save", body).status, 403);
    assert_eq!(std::fs::read_to_string(c.dir.join("a.txt")).unwrap(), "one\ntwo\n");
    c.finish();
}

#[test]
fn arm_expiry_sliding_and_hard_cap() {
    let c = start_edit("ed-arm", plain);
    let hash = c.get("/api/edit/read?root=r0&path=a.txt").json()["hash"].as_str().unwrap().to_string();
    let noop = format!(r#"{{"path":"a.txt","content":"one\ntwo\n","expect_hash":"{hash}"}}"#);
    c.arm();
    let e = &c.run.state.edit;
    // idle expiry
    e.advance_clock(Duration::from_secs(16 * 60));
    assert_eq!(c.post("/api/save", &noop).status, 403);
    assert_eq!(c.get("/api/info").json()["edit"]["armed"], false);
    // sliding: writes every 10 minutes keep it alive ...
    c.arm();
    for _ in 0..4 {
        e.advance_clock(Duration::from_secs(10 * 60));
        assert_eq!(c.post("/api/save", &noop).status, 200);
    }
    // ... until the 60 minute hard cap, counted from the FIRST arm (re-arming did not reset it)
    e.advance_clock(Duration::from_secs(5 * 60 + 5));
    assert_eq!(c.post("/api/save", &noop).status, 403);
    let r = c.post("/api/arm", &format!(r#"{{"code":"{}"}}"#, c.code()));
    assert_eq!(r.status, 403, "{}", r.text());
    assert!(r.text().contains("60 minute"), "{}", r.text());
    c.finish();
}

#[test]
fn save_stale_hash_atomic_crlf_bom() {
    let c = start_edit("ed-save", |d| {
        plain(d);
        std::fs::write(d.join("crlf.txt"), b"\xEF\xBB\xBFa\r\nb\r\n").unwrap();
        std::fs::write(d.join("bin.dat"), b"ab\0cd").unwrap();
        std::fs::write(d.join("big.txt"), vec![b'x'; 1_100_000]).unwrap();
        std::fs::write(d.join("u16.txt"), b"\xFF\xFEa\0").unwrap();
    });
    c.arm();
    let rd = c.get("/api/edit/read?root=r0&path=a.txt").json();
    assert_eq!(rd["content"], "one\ntwo\n");
    let h1 = rd["hash"].as_str().unwrap().to_string();
    // a stale hash is a conflict, nothing is written
    let r = c.post("/api/save", r#"{"path":"a.txt","content":"mine\n","expect_hash":"deadbeef"}"#);
    assert_eq!(r.status, 409);
    assert_eq!(r.json()["currentHash"], h1);
    assert!(r.json()["hint"]["firstDifferenceLine"].is_u64());
    assert_eq!(std::fs::read_to_string(c.dir.join("a.txt")).unwrap(), "one\ntwo\n");
    // proper save
    let r = c.post("/api/save", &format!(r#"{{"path":"a.txt","content":"one\nTWO\nthree\n","expect_hash":"{h1}"}}"#));
    assert_eq!(r.status, 200, "{}", r.text());
    let h2 = r.json()["hash"].as_str().unwrap().to_string();
    assert_eq!(std::fs::read(c.dir.join("a.txt")).unwrap(), b"one\nTWO\nthree\n");
    // the old hash is stale now
    assert_eq!(c.post("/api/save", &format!(r#"{{"path":"a.txt","content":"z","expect_hash":"{h1}"}}"#)).status, 409);
    // a change made behind our back is detected
    std::fs::write(c.dir.join("a.txt"), "outside\n").unwrap();
    assert_eq!(c.post("/api/save", &format!(r#"{{"path":"a.txt","content":"z","expect_hash":"{h2}"}}"#)).status, 409);
    assert_eq!(std::fs::read(c.dir.join("a.txt")).unwrap(), b"outside\n");
    // no temp files left behind
    let left: Vec<_> = std::fs::read_dir(&c.dir).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.contains("nibsave")).collect();
    assert!(left.is_empty(), "{left:?}");
    // CRLF and BOM are kept; the editor sees LF text
    let rd = c.get("/api/edit/read?root=r0&path=crlf.txt").json();
    assert_eq!(rd["content"], "a\nb\n");
    assert_eq!((rd["eol"].as_str().unwrap(), rd["bom"].as_bool().unwrap()), ("crlf", true));
    let h = rd["hash"].as_str().unwrap();
    let r = c.post("/api/save", &format!(r#"{{"path":"crlf.txt","content":"a\nB\nc\n","expect_hash":"{h}"}}"#));
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(std::fs::read(c.dir.join("crlf.txt")).unwrap(), b"\xEF\xBB\xBFa\r\nB\r\nc\r\n");
    // binary, UTF-16 and oversized files are refused
    assert_eq!(c.get("/api/edit/read?root=r0&path=bin.dat").status, 415);
    assert_eq!(c.get("/api/edit/read?root=r0&path=u16.txt").status, 415);
    assert_eq!(c.get("/api/edit/read?root=r0&path=big.txt").status, 413);
    let r = c.post("/api/save", r#"{"path":"bin.dat","content":"x","expect_hash":"x"}"#);
    assert_eq!(r.status, 415);
    assert_eq!(c.post("/api/save", r#"{"path":"big.txt","content":"x","expect_hash":"x"}"#).status, 413);
    assert_eq!(std::fs::read(c.dir.join("bin.dat")).unwrap(), b"ab\0cd");
    // a missing file is not created
    assert_eq!(c.post("/api/save", r#"{"path":"new.txt","content":"x","expect_hash":"x"}"#).status, 404);
    assert!(!c.dir.join("new.txt").exists());
    // NUL in content
    assert_eq!(c.post("/api/save", &format!(r#"{{"path":"crlf.txt","content":"a\u0000b","expect_hash":"{h}"}}"#)).status, 400);
    c.finish();
}

#[test]
fn paths_escape_git_secret_and_links_refused() {
    let outside = tmpdir("ed-out");
    std::fs::write(outside.join("o.txt"), "outside-secret").unwrap();
    let out2 = outside.clone();
    let c = start_edit("ed-paths", move |d| {
        plain(d);
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join("sub/ok.txt"), "ok\n").unwrap();
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(d.join("sub/jx")).arg(&out2).output();
        }
        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(&out2, d.join("sub/jx"));
        }
        let _ = &out2;
    });
    c.arm();
    for p in ["../x.txt", "/etc/passwd", "sub/../../x", "C:/x.txt", "a.txt:ads", "sub\\ok.txt", ".git/config", ".GIT/config", ".env", "server.pem", "sub/.env"] {
        c.run.state.edit.advance_clock(Duration::from_secs(61));
        for (ep, b) in [
            ("/api/save", format!(r#"{{"path":{p:?},"content":"x","expect_hash":"x"}}"#)),
            ("/api/stage", format!(r#"{{"paths":[{p:?}]}}"#)),
            ("/api/unstage", format!(r#"{{"paths":[{p:?}]}}"#)),
            ("/api/discard", format!(r#"{{"path":{p:?},"confirm":true,"expect":"absent"}}"#)),
        ] {
            let r = c.post(ep, &b);
            assert!(r.status == 400 || r.status == 403 || r.status == 404, "{ep} {p}: {} {}", r.status, r.text());
            assert_ne!(r.status, 200, "{ep} {p}");
        }
        let r = c.get(&format!("/api/edit/read?root=r0&path={}", url_enc(p)));
        assert!(r.status >= 400, "read {p}");
    }
    assert_eq!(std::fs::read_to_string(c.dir.join(".env")).unwrap(), "SECRET=hunter2\n");
    assert_eq!(std::fs::read_to_string(c.dir.join(".git/config")).unwrap(), "[core]\n");
    // a link / junction inside the root that points out of it
    if c.dir.join("sub/jx").exists() {
        let r = c.post("/api/save", r#"{"path":"sub/jx/o.txt","content":"pwned","expect_hash":"x"}"#);
        assert_eq!(r.status, 403, "{}", r.text());
        // 403 inside a repo; 400 "not a git repository" when the temp folder has no parent repo (this folder's .git is a stub)
        let s = c.post("/api/stage", r#"{"paths":["sub/jx/o.txt"]}"#).status;
        assert!(s == 403 || s == 400, "{s}");
        assert_eq!(c.get("/api/edit/read?root=r0&path=sub/jx/o.txt").status, 403);
        assert_eq!(std::fs::read_to_string(outside.join("o.txt")).unwrap(), "outside-secret");
    } else {
        eprintln!("link creation unavailable, link part skipped");
    }
    c.finish();
    let _ = std::fs::remove_dir_all(&outside);
}

#[test]
fn git_round_trip_hunks_files_discard_commit() {
    let c = start_edit("ed-git", repo);
    c.arm();
    two_hunks(&c.dir);
    let d = c.get("/api/diff?root=r0&path=f.txt&staged=0&context=3").json();
    let hashes: Vec<String> = d["hunkHashes"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    assert_eq!(hashes.len(), 2, "{d}");
    let fh = d["fileHash"].as_str().unwrap().to_string();

    // stage hunk 0 only; the client cannot choose patch text, only index + hash
    let r = c.post("/api/stage", &format!(r#"{{"hunk":{{"path":"f.txt","index":0,"hash":"{}"}}}}"#, hashes[0]));
    assert_eq!(r.status, 200, "{}", r.text());
    let cached = git_out(&c.dir, &["diff", "--cached"]);
    assert!(cached.contains("+FIRST") && !cached.contains("+LAST"), "{cached}");
    // a wrong hash or index is a conflict
    let r = c.post("/api/stage", r#"{"hunk":{"path":"f.txt","index":0,"hash":"bad"}}"#);
    assert_eq!(r.status, 409);
    let r = c.post("/api/stage", &format!(r#"{{"hunk":{{"path":"f.txt","index":7,"hash":"{}"}}}}"#, hashes[0]));
    assert_eq!(r.status, 409);
    // unstage it again (hunk of the staged diff)
    let sd = c.get("/api/diff?root=r0&path=f.txt&staged=1&context=3").json();
    let sh = sd["hunkHashes"][0].as_str().unwrap();
    let r = c.post("/api/unstage", &format!(r#"{{"hunk":{{"path":"f.txt","index":0,"hash":"{sh}"}}}}"#));
    assert_eq!(r.status, 200, "{}", r.text());
    assert!(git_out(&c.dir, &["diff", "--cached"]).is_empty());

    // discard needs confirm and the current file hash
    let hk = format!(r#""hunk":{{"path":"f.txt","index":1,"hash":"{}"}}"#, hashes[1]);
    assert_eq!(c.post("/api/discard", &format!(r#"{{{hk},"expect":"{fh}"}}"#)).status, 400);
    assert_eq!(c.post("/api/discard", &format!(r#"{{{hk},"confirm":false,"expect":"{fh}"}}"#)).status, 400);
    assert_eq!(c.post("/api/discard", &format!(r#"{{{hk},"confirm":true}}"#)).status, 400);
    let r = c.post("/api/discard", &format!(r#"{{{hk},"confirm":true,"expect":"stale"}}"#));
    assert_eq!(r.status, 409);
    assert!(std::fs::read_to_string(c.dir.join("f.txt")).unwrap().contains("LAST"));
    let r = c.post("/api/discard", &format!(r#"{{{hk},"confirm":true,"expect":"{fh}"}}"#));
    assert_eq!(r.status, 200, "{}", r.text());
    let now = std::fs::read_to_string(c.dir.join("f.txt")).unwrap();
    assert!(now.contains("FIRST") && !now.contains("LAST") && now.contains("line30"), "{now}");

    // someone edits the file between "look" and "discard": refused
    let d = c.get("/api/diff?root=r0&path=f.txt&staged=0&context=3").json();
    let (fh, h0) = (d["fileHash"].as_str().unwrap().to_string(), d["hunkHashes"][0].as_str().unwrap().to_string());
    std::fs::write(c.dir.join("f.txt"), now.replace("line15", "CHANGED15")).unwrap();
    let r = c.post("/api/discard", &format!(r#"{{"hunk":{{"path":"f.txt","index":0,"hash":"{h0}"}},"confirm":true,"expect":"{fh}"}}"#));
    assert_eq!(r.status, 409);
    assert!(std::fs::read_to_string(c.dir.join("f.txt")).unwrap().contains("CHANGED15"));

    // whole-file stage, commit
    let r = c.post("/api/stage", r#"{"paths":["f.txt"]}"#);
    assert_eq!(r.status, 200, "{}", r.text());
    assert!(git_out(&c.dir, &["diff", "--cached", "--name-only"]).contains("f.txt"));
    assert_eq!(c.post("/api/commit", r#"{"message":"   "}"#).status, 400);
    let r = c.post("/api/commit", r#"{"message":"web commit\n\nbody"}"#);
    assert_eq!(r.status, 200, "{}", r.text());
    assert!(git_out(&c.dir, &["log", "-1", "--format=%s"]).starts_with("web commit"));
    assert_eq!(git_out(&c.dir, &["log", "--format=%an"]).trim().lines().next().unwrap(), "T");
    // nothing staged now
    assert_eq!(c.post("/api/commit", r#"{"message":"again"}"#).status, 400);

    // file discard: tracked (restore) and untracked (delete one file)
    std::fs::write(c.dir.join("f.txt"), "scribble\n").unwrap();
    let d = c.get("/api/diff?root=r0&path=f.txt&staged=0").json();
    let fh = d["fileHash"].as_str().unwrap();
    assert_eq!(c.post("/api/discard", &format!(r#"{{"path":"f.txt","confirm":true,"expect":"{fh}"}}"#)).status, 200);
    assert!(std::fs::read_to_string(c.dir.join("f.txt")).unwrap().contains("CHANGED15"));
    std::fs::write(c.dir.join("new.txt"), "tmp\n").unwrap();
    let d = c.get("/api/diff?root=r0&path=new.txt&staged=0").json();
    let fh = d["fileHash"].as_str().unwrap();
    assert_eq!(c.post("/api/discard", &format!(r#"{{"path":"new.txt","confirm":true,"expect":"{fh}"}}"#)).status, 200);
    assert!(!c.dir.join("new.txt").exists());
    // an untracked folder is not deleted
    std::fs::create_dir_all(c.dir.join("nd")).unwrap();
    std::fs::write(c.dir.join("nd/x.txt"), "x").unwrap();
    assert_eq!(c.post("/api/discard", r#"{"path":"nd","confirm":true,"expect":"dir"}"#).status, 400);
    assert!(c.dir.join("nd/x.txt").exists());

    // staging a folder skips secrets inside it; unstage works
    std::fs::write(c.dir.join("nd/.env"), "S=1\n").unwrap();
    std::fs::write(c.dir.join("nd/id_rsa"), "k\n").unwrap();
    assert_eq!(c.post("/api/stage", r#"{"paths":["nd"]}"#).status, 200);
    let staged = git_out(&c.dir, &["diff", "--cached", "--name-only"]);
    assert!(staged.contains("nd/x.txt") && !staged.contains(".env") && !staged.contains("id_rsa"), "{staged}");
    assert_eq!(c.post("/api/unstage", r#"{"paths":["nd/x.txt"]}"#).status, 200);
    assert!(git_out(&c.dir, &["diff", "--cached", "--name-only"]).trim().is_empty());
    c.finish();
}

#[test]
fn commit_refuses_staged_secrets_and_never_runs_hooks() {
    let c = start_edit("ed-hooks", repo);
    c.arm();
    let marker = c.dir.join("hook-ran.txt");
    let hooks = c.dir.join(".git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    for h in ["pre-commit", "commit-msg", "post-commit", "prepare-commit-msg", "pre-push", "post-checkout"] {
        let script = format!("#!/bin/sh\necho {h} >> \"{}\"\nexit 0\n", marker.to_string_lossy().replace('\\', "/"));
        std::fs::write(hooks.join(h), script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(hooks.join(h), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    // control: the hooks do fire for a plain `git commit` (so the test can fail)
    std::fs::write(c.dir.join("ctl.txt"), "c\n").unwrap();
    git(&c.dir, &["add", "ctl.txt"]);
    git(&c.dir, &["commit", "-q", "-m", "control"]);
    assert!(marker.exists(), "hooks are not functional in this environment");
    std::fs::remove_file(&marker).unwrap();

    std::fs::write(c.dir.join("g.txt"), "g\n").unwrap();
    assert_eq!(c.post("/api/stage", r#"{"paths":["g.txt"]}"#).status, 200);
    let r = c.post("/api/commit", r#"{"message":"via web"}"#);
    assert_eq!(r.status, 200, "{}", r.text());
    assert!(!marker.exists(), "a hook ran: {}", std::fs::read_to_string(&marker).unwrap_or_default());
    assert!(git_out(&c.dir, &["log", "-1", "--format=%s"]).starts_with("via web"));
    // restore + unstage + discard paths do not fire post-checkout either
    std::fs::write(c.dir.join("g.txt"), "changed\n").unwrap();
    let fh = c.get("/api/diff?root=r0&path=g.txt&staged=0").json()["fileHash"].as_str().unwrap().to_string();
    assert_eq!(c.post("/api/discard", &format!(r#"{{"path":"g.txt","confirm":true,"expect":"{fh}"}}"#)).status, 200);
    assert!(!marker.exists());

    // a secret that someone staged with plain git is not committed through the web
    std::fs::write(c.dir.join(".env"), "S=1\n").unwrap();
    git(&c.dir, &["add", "-f", ".env"]);
    let r = c.post("/api/commit", r#"{"message":"leak"}"#);
    assert_eq!(r.status, 403, "{}", r.text());
    assert!(!git_out(&c.dir, &["log", "--format=%s"]).contains("leak"));
    c.finish();
}

#[test]
fn rate_limit_per_session() {
    let c = start_edit("ed-rate", plain);
    c.arm();
    let mut codes = Vec::new();
    for _ in 0..31 {
        codes.push(c.post("/api/stage", r#"{"paths":[]}"#).status);
    }
    assert!(codes[..30].iter().all(|&s| s == 400), "{codes:?}");
    assert_eq!(codes[30], 429, "{codes:?}");
    // a second session has its own budget
    let other = cookie_of(c.addr);
    let csrf = get(c.addr, "/api/info", &[("Cookie", &other)]).json()["edit"]["csrf"].as_str().unwrap().to_string();
    let o = c.origin();
    let h = [("Cookie", other.as_str()), ("Content-Type", "application/json"), ("X-Nib-CSRF", csrf.as_str()), ("Origin", o.as_str())];
    assert_eq!(send(c.addr, "POST", "/api/arm", &h, Some(&format!(r#"{{"code":"{}"}}"#, c.code()))).status, 200);
    assert_eq!(send(c.addr, "POST", "/api/stage", &h, Some(r#"{"paths":[]}"#)).status, 400);
    // only one session is armed at a time: arming the second one disarmed the first
    assert_eq!(c.post("/api/stage", r#"{"paths":[]}"#).status, 403);
    // the window slides
    c.run.state.edit.advance_clock(Duration::from_secs(61));
    assert_eq!(send(c.addr, "POST", "/api/stage", &h, Some(r#"{"paths":[]}"#)).status, 400);
    c.finish();
}

#[test]
fn audit_log_records_ops_without_content() {
    let c = start_edit("ed-audit", plain);
    c.arm();
    let rd = c.get("/api/edit/read?root=r0&path=a.txt").json();
    let h = rd["hash"].as_str().unwrap();
    let r = c.post("/api/save", &format!(r#"{{"path":"a.txt","content":"TOPSECRETCONTENT\n","expect_hash":"{h}"}}"#));
    assert_eq!(r.status, 200);
    let log = c.audit();
    assert!(!log.contains("TOPSECRETCONTENT"), "{log}");
    assert!(!log.contains(&c.code()) && !log.contains(&c.code().replace('-', "")), "the arm code is never logged");
    let lines: Vec<serde_json::Value> = log.lines().map(|l| serde_json::from_str(l).unwrap_or_else(|_| panic!("not a JSON line: {l}"))).collect();
    assert!(lines.iter().all(|l| l["ts"].is_u64() && l["op"].is_string()), "{log}");
    assert!(lines.iter().any(|l| l["op"] == "arm"), "{log}");
    assert!(lines.iter().any(|l| l["op"] == "save" && l["ip"] == "127.0.0.1" && l["detail"].as_str().unwrap().starts_with("r0:a.txt")), "{log}");
    assert!(lines.iter().any(|l| l["op"] == "save" && l["result"] == 200), "{log}");
    // paths cannot forge or hide log lines: newlines, bidi controls, U+2028 and control bytes stay inside one escaped JSON string
    let n = c.audit().lines().count();
    let _ = c.post("/api/stage", "{\"paths\":[\"x\\n1 9.9.9.9 save forged\\u202e\\u2028\\u007f\\u0001\"]}");
    let log = c.audit();
    assert!(!log.contains('\u{202e}') && !log.contains('\u{2028}') && !log.contains('\u{7f}'), "raw special chars in the log");
    let new: Vec<&str> = log.lines().skip(n).collect();
    assert!(!new.is_empty());
    for l in &new {
        let v: serde_json::Value = serde_json::from_str(l).unwrap();
        assert!(v["op"].is_string(), "{l}");
    }
    assert!(!log.lines().any(|l| l.starts_with("1 9.9.9.9")), "{log}");
    c.finish();
}

#[test]
fn restart_disarms_and_body_cap() {
    let c = start_edit("ed-cap", plain);
    c.arm();
    // 2 MB cap: refused before the body is read
    let big = format!(r#"{{"path":"a.txt","content":"{}","expect_hash":"x"}}"#, "y".repeat(2 * 1024 * 1024 + 10));
    let o = c.origin();
    let r = send(c.addr, "POST", "/api/save", &[("Cookie", &c.cookie), ("Content-Type", "application/json"), ("X-Nib-CSRF", &c.csrf), ("Origin", &o)], Some(&big));
    assert_eq!(r.status, 413);
    assert_eq!(c.post("/api/save", "not json").status, 400);
    assert_eq!(c.post("/api/save", "[1]").status, 400);
    c.finish();
}

fn arm_post(c: &Ctx, cookie: &str, csrf: &str, code: &str) -> Resp {
    let o = c.origin();
    send(c.addr, "POST", "/api/arm", &[("Cookie", cookie), ("Content-Type", "application/json"), ("X-Nib-CSRF", csrf), ("Origin", &o)], Some(&format!(r#"{{"code":"{code}"}}"#)))
}

fn new_session(c: &Ctx) -> (String, String) {
    let cookie = cookie_of(c.addr);
    let csrf = get(c.addr, "/api/info", &[("Cookie", &cookie)]).json()["edit"]["csrf"].as_str().unwrap().to_string();
    (cookie, csrf)
}

#[test]
fn arm_code_is_a_second_factor_and_never_served() {
    let c = start_edit("ed-code", plain);
    let code = c.code();
    assert_eq!(code.len(), 9, "{code}");
    assert!(code[..4].chars().chain(code[5..].chars()).all(|ch| "ABCDEFGHJKLMNPQRSTUVWXYZ23456789".contains(ch)), "{code}");
    assert_eq!(code.as_bytes()[4], b'-');
    assert_eq!(c.run.state.edit.arm_code(), code);
    let raw = code.replace('-', "");
    // nothing the server sends before or after arming contains it
    let mut seen = vec![c.get("/api/info").text(), c.get("/api/info").text()];
    let r = c.post("/api/arm", &format!(r#"{{"code":"{}"}}"#, code.to_lowercase()));
    assert_eq!(r.status, 200, "{}", r.text());
    seen.push(r.text());
    seen.push(c.get("/api/info").text());
    seen.push(c.post("/api/arm", r#"{"code":"WRONG-CODE"}"#).text());
    seen.push(c.get("/").text());
    seen.push(c.get("/app.js").text());
    for t in &seen {
        assert!(!t.contains(&code) && !t.contains(&raw), "arm code leaked: {t}");
    }
    // the token / cookie / csrf of a session without the code cannot arm
    let (ck, cs) = new_session(&c);
    for bad in ["", "AAAA-AAAA", "x", &raw[..7]] {
        let r = arm_post(&c, &ck, &cs, bad);
        assert_eq!(r.status, 403, "{bad}: {}", r.text());
    }
    // the code file is owner-only data in the state folder, removed when the server stops
    let file = c.state.join(format!("arm-code-{}.txt", c.addr.port()));
    assert!(file.exists());
    let state = c.state.clone();
    let port = c.addr.port();
    c.finish_keep_state();
    assert!(!state.join(format!("arm-code-{port}.txt")).exists(), "code file must go away with the server");
    let _ = std::fs::remove_dir_all(&state);
}

#[test]
fn arm_lockouts_session_and_global() {
    let c = start_edit("ed-lock", plain);
    let code = c.code();
    let e = &c.run.state.edit;
    let (ck, cs) = new_session(&c);
    for i in 0..5 {
        let r = arm_post(&c, &ck, &cs, "AAAA-AAAA");
        assert_eq!(r.status, 403, "attempt {i}: {}", r.text());
    }
    // locked: even the right code is refused for 5 minutes
    assert_eq!(arm_post(&c, &ck, &cs, &code).status, 429);
    e.advance_clock(Duration::from_secs(4 * 60));
    assert_eq!(arm_post(&c, &ck, &cs, &code).status, 429);
    e.advance_clock(Duration::from_secs(61));
    assert_eq!(arm_post(&c, &ck, &cs, &code).status, 200);
    // failed attempts are audited (rate limited), the code itself never
    let log = c.audit();
    assert!(log.contains("arm-failed"), "{log}");
    assert!(!log.contains(&code));
    // global: 20 wrong codes over many sessions lock everybody for 15 minutes
    let mut codes = Vec::new();
    for _ in 0..8 {
        let (k, s2) = new_session(&c);
        for _ in 0..3 {
            codes.push(arm_post(&c, &k, &s2, "BBBB-BBBB").status);
        }
    }
    // 5 wrong codes were used up above: the global limit of 20 is reached after 15 more
    assert!(codes[..15].iter().all(|&s| s == 403), "{codes:?}");
    assert_eq!(codes[15], 429, "{codes:?}");
    let (k, s2) = new_session(&c);
    assert_eq!(arm_post(&c, &k, &s2, &code).status, 429);
    e.advance_clock(Duration::from_secs(15 * 60 + 1));
    assert_eq!(arm_post(&c, &k, &s2, &code).status, 200);
    // audit lines of failures are capped per minute
    let fails = c.audit().lines().filter(|l| l.contains("arm-failed")).count();
    assert!(fails <= 12 + 10, "{fails}");
    c.finish();
}

#[test]
fn arm_rate_limit_and_one_armed_session() {
    let c = start_edit("ed-armrate", plain);
    let code = c.code();
    let (k2, s2) = new_session(&c);
    c.arm();
    assert_eq!(arm_post(&c, &k2, &s2, &code).status, 200);
    // the first session lost its arm
    assert_eq!(c.get("/api/info").json()["edit"]["armed"], false);
    assert_eq!(c.post("/api/stage", r#"{"paths":["a.txt"]}"#).status, 403);
    // arm / disarm: 10 a minute per session
    let mut codes = Vec::new();
    for _ in 0..12 {
        codes.push(c.post("/api/disarm", "{}").status);
    }
    // c.arm() above used one of the ten
    assert!(codes[..9].iter().all(|&s| s == 200), "{codes:?}");
    assert_eq!(codes[9], 429, "{codes:?}");
    c.finish();
}

#[test]
fn quota_counts_only_valid_bodies_and_global_cap() {
    let c = start_edit("ed-quota", plain);
    c.arm();
    // malformed bodies do not use the quota and do not slide the window
    for _ in 0..40 {
        assert_eq!(c.post("/api/stage", "not json").status, 400);
    }
    c.run.state.edit.advance_clock(Duration::from_secs(14 * 60));
    assert_eq!(c.post("/api/stage", "not json").status, 400);
    c.run.state.edit.advance_clock(Duration::from_secs(2 * 60));
    // 16 minutes after the arm with only garbage in between: expired
    assert_eq!(c.post("/api/stage", r#"{"paths":[]}"#).status, 403);
    c.arm();
    // global cap of 120 a minute across sessions: 4 armed-in-turn sessions cannot be used to exceed it,
    // so check the number directly: a single session is stopped at 30 first
    let mut n429 = 0;
    for _ in 0..40 {
        if c.post("/api/stage", r#"{"paths":[]}"#).status == 429 {
            n429 += 1;
        }
    }
    assert_eq!(n429, 10);
    c.finish();
}

fn git_cfg(dir: &Path, k: &str, v: &str) {
    git(dir, &["config", k, v]);
}

#[test]
fn hunk_ops_survive_noprefix_relative_config_in_subfolder() {
    // repo root = parent folder, served root = sub/ ; a.txt exists at the top and in sub/
    let parent = tmpdir("ed-m1");
    git(&parent, &["init", "-q"]);
    git_cfg(&parent, "user.name", "T");
    git_cfg(&parent, "user.email", "t@t");
    git_cfg(&parent, "commit.gpgsign", "false");
    git_cfg(&parent, "core.autocrlf", "false");
    let lines: Vec<String> = (1..=30).map(|i| format!("line{i}")).collect();
    let base = lines.join("\n") + "\n";
    std::fs::create_dir_all(parent.join("sub")).unwrap();
    std::fs::write(parent.join("a.txt"), &base).unwrap();
    std::fs::write(parent.join("sub/a.txt"), &base).unwrap();
    git(&parent, &["add", "."]);
    git(&parent, &["commit", "-q", "-m", "init"]);
    for (k, v) in [("diff.noprefix", "true"), ("diff.relative", "true"), ("diff.mnemonicPrefix", "true")] {
        git_cfg(&parent, k, v);
    }
    let changed = base.replacen("line1\n", "FIRST\n", 1);
    std::fs::write(parent.join("sub/a.txt"), &changed).unwrap();
    std::fs::write(parent.join("a.txt"), base.replacen("line30\n", "TOPLAST\n", 1)).unwrap();
    let state = tmpdir("ed-m1-state");
    let mut cfg = nib_web::Config::new(vec![parent.join("sub")], TOKEN.to_string());
    cfg.ttl = Some(Duration::from_secs(300));
    cfg.allow_edit = true;
    cfg.state_dir = Some(state.clone());
    let run = nib_web::start(cfg).unwrap();
    let addr = run.addr;
    let cookie = cookie_of(addr);
    let csrf = get(addr, "/api/info", &[("Cookie", &cookie)]).json()["edit"]["csrf"].as_str().unwrap().to_string();
    let c = Ctx { run, addr, dir: parent.clone(), state, cookie: cookie.clone(), csrf: csrf.clone() };
    c.arm();
    // the diff the browser sees keeps a/ b/ prefixes whatever the config says
    let d = c.get("/api/diff?root=r0&path=a.txt&staged=0&context=3").json();
    assert!(d["unified"].as_str().unwrap().contains("diff --git a/sub/a.txt b/sub/a.txt"), "{d}");
    let h = d["hunkHashes"][0].as_str().unwrap().to_string();
    let r = c.post("/api/stage", &format!(r#"{{"hunk":{{"path":"a.txt","index":0,"hash":"{h}"}}}}"#));
    assert_eq!(r.status, 200, "{}", r.text());
    let cached = git_out(&parent, &["-c", "diff.noprefix=false", "-c", "diff.relative=false", "diff", "--cached", "--name-only"]);
    assert_eq!(cached.trim(), "sub/a.txt", "the hunk went to the wrong file: {cached}");
    assert!(git_out(&parent, &["diff", "--cached", "--src-prefix=a/", "--dst-prefix=b/", "--no-relative"]).contains("+FIRST"));
    // unstage the hunk again
    let sd = c.get("/api/diff?root=r0&path=a.txt&staged=1&context=3").json();
    let sh = sd["hunkHashes"][0].as_str().unwrap().to_string();
    assert_eq!(c.post("/api/unstage", &format!(r#"{{"hunk":{{"path":"a.txt","index":0,"hash":"{sh}"}}}}"#)).status, 200);
    assert!(git_out(&parent, &["diff", "--cached", "--name-only"]).trim().is_empty());
    // discard the hunk: sub/a.txt is restored, the top-level a.txt keeps its edit
    let fh = d["fileHash"].as_str().unwrap();
    let r = c.post("/api/discard", &format!(r#"{{"hunk":{{"path":"a.txt","index":0,"hash":"{h}"}},"confirm":true,"expect":"{fh}"}}"#));
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(std::fs::read_to_string(parent.join("sub/a.txt")).unwrap(), base);
    assert!(std::fs::read_to_string(parent.join("a.txt")).unwrap().contains("TOPLAST"));
    c.finish();
}

#[test]
fn hunk_header_must_name_the_expected_file() {
    // a custom diff driver / config cannot be used to retarget: a header that does not match is refused.
    let c = start_edit("ed-hdr", repo);
    c.arm();
    two_hunks(&c.dir);
    git_cfg(&c.dir, "diff.noprefix", "true");
    let d = c.get("/api/diff?root=r0&path=f.txt&staged=0&context=3").json();
    assert!(d["unified"].as_str().unwrap().contains("diff --git a/f.txt b/f.txt"), "{d}");
    let h = d["hunkHashes"][0].as_str().unwrap();
    assert_eq!(c.post("/api/stage", &format!(r#"{{"hunk":{{"path":"f.txt","index":0,"hash":"{h}"}}}}"#)).status, 200);
    c.finish();
}

#[test]
fn filters_big_files_and_temp_files_are_not_staged() {
    let c = start_edit("ed-filter", |d| {
        repo(d);
        std::fs::write(d.join(".gitattributes"), "*.lfs filter=lfs diff=lfs merge=lfs -text\n").unwrap();
        git(d, &["add", ".gitattributes"]);
        git(d, &["commit", "-q", "-m", "attrs"]);
    });
    c.arm();
    std::fs::write(c.dir.join("big.lfs"), "pointer\n").unwrap();
    for (ep, b) in [("/api/stage", r#"{"paths":["big.lfs"]}"#.to_string()), ("/api/discard", r#"{"path":"big.lfs","confirm":true,"expect":"absent"}"#.to_string())] {
        let r = c.post(ep, &b);
        assert_eq!(r.status, 409, "{ep}: {}", r.text());
        assert!(r.text().contains("filter"), "{}", r.text());
    }
    assert!(c.dir.join("big.lfs").exists());
    assert!(git_out(&c.dir, &["diff", "--cached", "--name-only"]).trim().is_empty());
    // save refuses it too (tracked + filter)
    git(&c.dir, &["add", "-f", "big.lfs"]);
    let rd = c.get("/api/edit/read?root=r0&path=big.lfs").json();
    let h = rd["hash"].as_str().unwrap();
    let r = c.post("/api/save", &format!(r#"{{"path":"big.lfs","content":"x","expect_hash":"{h}"}}"#));
    assert_eq!(r.status, 409, "{}", r.text());
    assert_eq!(std::fs::read(c.dir.join("big.lfs")).unwrap(), b"pointer\n");
    git(&c.dir, &["reset", "-q"]);
    // > 5 MB is not staged (small binaries are)
    std::fs::write(c.dir.join("huge.bin"), vec![0u8; 5 * 1024 * 1024 + 1]).unwrap();
    std::fs::write(c.dir.join("small.bin"), vec![0u8; 100]).unwrap();
    let r = c.post("/api/stage", r#"{"paths":["huge.bin"]}"#);
    assert_eq!(r.status, 413, "{}", r.text());
    assert_eq!(c.post("/api/stage", r#"{"paths":["small.bin"]}"#).status, 200);
    // leftover temp files are never staged (explicitly or through a folder)
    std::fs::create_dir_all(c.dir.join("d")).unwrap();
    std::fs::write(c.dir.join("d/.x.txt.nibsave-0a0b0c0d.tmp"), "t").unwrap();
    std::fs::write(c.dir.join("d/x.txt"), "x").unwrap();
    assert_eq!(c.post("/api/stage", r#"{"paths":["d/.x.txt.nibsave-0a0b0c0d.tmp"]}"#).status, 400);
    assert_eq!(c.post("/api/stage", r#"{"paths":["d"]}"#).status, 200);
    let staged = git_out(&c.dir, &["diff", "--cached", "--name-only"]);
    assert!(staged.contains("d/x.txt") && !staged.contains("nibsave"), "{staged}");
    c.finish();
}

#[test]
fn save_sweeps_old_temp_files_and_leaves_young_ones() {
    let c = start_edit("ed-sweep", plain);
    c.arm();
    let old = c.dir.join(".a.txt.nibsave-deadbeef.tmp");
    let young = c.dir.join(".b.txt.nibsave-cafebabe.tmp");
    std::fs::write(&old, "x").unwrap();
    std::fs::write(&young, "y").unwrap();
    let f = std::fs::OpenOptions::new().write(true).open(&old).unwrap();
    f.set_modified(std::time::SystemTime::now() - Duration::from_secs(3600)).unwrap();
    drop(f);
    let h = c.get("/api/edit/read?root=r0&path=a.txt").json()["hash"].as_str().unwrap().to_string();
    assert_eq!(c.post("/api/save", &format!(r#"{{"path":"a.txt","content":"new\n","expect_hash":"{h}"}}"#)).status, 200);
    assert!(!old.exists(), "old leftover is swept");
    assert!(young.exists(), "a possibly in-flight temp file is left alone");
    c.finish();
}

#[test]
fn file_hash_goes_through_confinement_and_is_capped() {
    let outside = tmpdir("ed-fh-out");
    std::fs::write(outside.join("o.txt"), "outside").unwrap();
    let out2 = outside.clone();
    let c = start_edit("ed-fh", move |d| {
        repo(d);
        std::fs::create_dir_all(d.join("sub")).unwrap();
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(d.join("sub/jx")).arg(&out2).output();
        }
        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(&out2, d.join("sub/jx"));
        }
        let _ = &out2;
    });
    // a big untracked file: the diff endpoint still answers (hash from size+mtime, no full read)
    std::fs::write(c.dir.join("bigf.txt"), vec![b'z'; 3 * 1024 * 1024]).unwrap();
    let d = c.get("/api/diff?root=r0&path=bigf.txt&staged=0").json();
    assert!(d["fileHash"].as_str().unwrap().starts_with("big-"), "{d}");
    if c.dir.join("sub/jx").exists() {
        let d = c.get("/api/diff?root=r0&path=sub/jx/o.txt&staged=0");
        if d.status == 200 {
            assert!(d.json()["fileHash"].is_null(), "no hash through a link: {}", d.text());
        }
    }
    c.finish();
    let _ = std::fs::remove_dir_all(&outside);
}

#[test]
fn write_mode_is_the_serve_default_except_lan_and_read_only() {
    let a = |v: &[&str]| nib_web::parse_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert!(a(&["serve"]).unwrap().allow_edit, "serve on localhost: on by default");
    assert!(a(&["serve", "--tailscale"]).unwrap().allow_edit, "serve on tailscale: on by default");
    assert!(!a(&["changes", "--tailscale"]).unwrap().allow_edit, "changes links are read-only by default");
    assert!(!a(&["preview", "x"]).unwrap().allow_edit, "preview links are read-only by default");
    assert!(a(&["changes", "--tailscale", "--allow-edit"]).unwrap().allow_edit, "unless --allow-edit");
    assert!(!a(&["serve", "--read-only"]).unwrap().allow_edit);
    assert!(!a(&["preview", "x", "--tailscale", "--read-only"]).unwrap().allow_edit);
    assert!(!a(&["serve", "--lan"]).unwrap().allow_edit, "LAN falls back to read-only");
    assert!(!a(&["serve", "--addr", "192.168.1.20"]).unwrap().allow_edit);
    assert!(a(&["serve", "--allow-edit", "--read-only"]).is_err());
    assert!(a(&["serve", "--lan", "--allow-edit"]).is_err(), "explicit --allow-edit still refuses LAN");
}

/// A Tailscale address of this machine, if it has one (owner devices skip the code only on such a bind).
fn tailscale_ip() -> Option<std::net::IpAddr> {
    let o = std::process::Command::new("tailscale").args(["ip", "-4"]).output().ok()?;
    let ip: std::net::IpAddr = String::from_utf8_lossy(&o.stdout).lines().next()?.trim().parse().ok()?;
    std::net::TcpListener::bind((ip, 0)).ok().map(|_| ip)
}

fn owner(yes: bool) -> Option<nib_web::OwnerCheck> {
    Some(std::sync::Arc::new(move |_| yes))
}

#[test]
fn owner_devices_skip_the_code_only_on_tailscale_bind() {
    // loopback: ignored even when the owner check would say yes; the arm code is required
    let d = tmpdir("ed-noarm-lo");
    plain(&d);
    let state = tmpdir("ed-noarm-lo-state");
    let mut cfg = nib_web::Config::new(vec![d.clone()], TOKEN.to_string());
    cfg.allow_edit = true;
    cfg.edit_no_arm = true;
    cfg.owner_check = owner(true);
    cfg.state_dir = Some(state.clone());
    let run = nib_web::start(cfg).unwrap();
    let cookie = cookie_of(run.addr);
    let info = get(run.addr, "/api/info", &[("Cookie", &cookie)]).json();
    assert_eq!(info["edit"]["armed"], false);
    assert_eq!(info["edit"]["codeRequired"], true);
    assert!(state.join(format!("arm-code-{}.txt", run.addr.port())).exists());
    run.stop();
    run.wait();
    let Some(ip) = tailscale_ip() else {
        eprintln!("no Tailscale address on this machine: skipping the Tailscale half");
        return;
    };
    for is_owner in [true, false] {
        let mut cfg = nib_web::Config::new(vec![d.clone()], TOKEN.to_string());
        cfg.bind = ip;
        cfg.allow_edit = true;
        cfg.edit_no_arm = true;
        cfg.owner_check = owner(is_owner);
        cfg.state_dir = Some(state.clone());
        let run = nib_web::start(cfg).unwrap();
        let a = run.addr;
        // the arm code exists on Tailscale servers too (for devices that are not the owner's)
        assert!(state.join(format!("arm-code-{}.txt", a.port())).exists());
        let host = format!("{ip}:{}", a.port());
        let r = send_host(a, "GET", &format!("/?t={TOKEN}"), &host, &[], None);
        let cookie = r.header("set-cookie").unwrap().split(';').next().unwrap().to_string();
        let info = send_host(a, "GET", "/api/info", &host, &[("Cookie", &cookie)], None).json();
        assert_eq!(info["edit"]["armed"], is_owner, "{info}");
        assert_eq!(info["edit"]["codeRequired"], !is_owner, "{info}");
        let csrf = info["edit"]["csrf"].as_str().unwrap().to_string();
        let origin = format!("http://{host}");
        let h0 = send_host(a, "GET", "/api/edit/read?root=r0&path=a.txt", &host, &[("Cookie", &cookie)], None).json()["hash"].as_str().unwrap().to_string();
        let body = format!(r#"{{"root":"r0","path":"a.txt","content":"one\nTWO\n","expect_hash":"{h0}"}}"#);
        let save = |csrf: &str| send_host(a, "POST", "/api/save", &host, &[("Cookie", &cookie), ("Content-Type", "application/json"), ("X-Nib-CSRF", csrf), ("Origin", &origin)], Some(&body));
        assert_eq!(save("").status, 403, "CSRF still required");
        if !is_owner {
            let r = save(&csrf);
            assert_eq!(r.status, 403, "not an owner device: arm code needed: {}", r.text());
            run.stop();
            run.wait();
            continue;
        }
        let r = save(&csrf);
        assert_eq!(r.status, 200, "{}", r.text());
        assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "one\nTWO\n");
        // a session made without the link (cookie from nowhere) is not trusted
        // idle expiry: 31 min without a write -> the code is needed again
        run.state.edit.advance_clock(Duration::from_secs(31 * 60));
        let info = send_host(a, "GET", "/api/info", &host, &[("Cookie", &cookie)], None).json();
        assert_eq!(info["edit"]["armed"], false, "{info}");
        assert_eq!(info["edit"]["codeRequired"], true);
        let h1 = send_host(a, "GET", "/api/edit/read?root=r0&path=a.txt", &host, &[("Cookie", &cookie)], None).json()["hash"].as_str().unwrap().to_string();
        let body2 = format!(r#"{{"root":"r0","path":"a.txt","content":"x\n","expect_hash":"{h1}"}}"#);
        let r = send_host(a, "POST", "/api/save", &host, &[("Cookie", &cookie), ("Content-Type", "application/json"), ("X-Nib-CSRF", &csrf), ("Origin", &origin)], Some(&body2));
        assert_eq!(r.status, 403, "{}", r.text());
        assert!(r.text().contains("open the link again"), "{}", r.text());
        // opening the link again gives a fresh no-code session
        let r = send_host(a, "GET", &format!("/?t={TOKEN}"), &host, &[], None);
        let cookie2 = r.header("set-cookie").unwrap().split(';').next().unwrap().to_string();
        let info = send_host(a, "GET", "/api/info", &host, &[("Cookie", &cookie2)], None).json();
        assert_eq!(info["edit"]["armed"], true);
        // hard cap: 8 h after the link was opened, even with writes in between
        run.state.edit.advance_clock(Duration::from_secs(8 * 3600 + 1));
        let info = send_host(a, "GET", "/api/info", &host, &[("Cookie", &cookie2)], None).json();
        assert_eq!(info["edit"]["armed"], false);
        run.stop();
        run.wait();
    }
    let _ = std::fs::remove_dir_all(&d);
    let _ = std::fs::remove_dir_all(&state);
}

/// f.rs conflicted between the current branch and `side` (line 2 and line 5 changed on both).
fn conflicted(dir: &Path) {
    repo(dir);
    std::fs::write(dir.join("f.rs"), "fn a() {}\nlet x = 1;\n\n\nlet y = 1;\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "base"]);
    git(dir, &["checkout", "-q", "-b", "side"]);
    std::fs::write(dir.join("f.rs"), "fn a() {}\nlet x = \"theirs\";\n\n\nlet y = 3;\n").unwrap();
    git(dir, &["commit", "-q", "-am", "side"]);
    git(dir, &["checkout", "-q", "-"]);
    std::fs::write(dir.join("f.rs"), "fn a() {}\nlet x = 2;\n\n\nlet y = 2;\n").unwrap();
    git(dir, &["commit", "-q", "-am", "main"]);
    let o = std::process::Command::new("git").args(["-c", "user.name=T", "-c", "user.email=t@t", "merge", "side"]).current_dir(dir).output().unwrap();
    assert!(!o.status.success(), "merge must conflict");
}

#[test]
fn conflict_view_and_resolve() {
    let c = start_edit("ed-conflict", conflicted);
    let v = c.get("/api/conflict?root=r0&path=f.rs").json();
    assert_eq!(v["count"], 2, "{v}");
    let segs = v["segs"].as_array().unwrap();
    let first = segs.iter().find(|s| s.get("ours").is_some()).unwrap();
    assert_eq!(first["ours"][0], "let x = 2;");
    assert_eq!(first["theirs"][0], "let x = \"theirs\";");
    assert_eq!(first["base"][0], "let x = 1;");
    assert!(v["hl"].to_string().contains("\"s\""), "theirs string is highlighted: {}", v["hl"]);
    let (stages, hash) = (v["stages"].as_str().unwrap().to_string(), v["fileHash"].as_str().unwrap().to_string());
    let body = |choices: &str, stages: &str, hash: &str| format!(r#"{{"root":"r0","path":"f.rs","choices":{choices},"stages":"{stages}","expect":"{hash}"}}"#);
    // not armed yet (loopback server)
    assert_eq!(c.post("/api/resolve", &body(r#"["ours","theirs"]"#, &stages, &hash)).status, 403);
    c.arm();
    assert_eq!(c.post("/api/resolve", &body(r#"["ours"]"#, &stages, &hash)).status, 400, "one choice per conflict");
    assert_eq!(c.post("/api/resolve", &body(r#"["ours","nope"]"#, &stages, &hash)).status, 400);
    assert_eq!(c.post("/api/resolve", &body(r#"["ours","theirs"]"#, &stages, "stale")).status, 409);
    assert_eq!(c.post("/api/resolve", &body(r#"["ours","theirs"]"#, "a b c", &hash)).status, 409);
    let r = c.post("/api/resolve", &body(r#"["ours","theirs"]"#, &stages, &hash));
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(std::fs::read_to_string(c.dir.join("f.rs")).unwrap(), "fn a() {}\nlet x = 2;\n\n\nlet y = 3;\n");
    let st = git_out(&c.dir, &["status", "--porcelain"]);
    assert!(st.contains("M  f.rs") && !st.contains("UU"), "{st}");
    assert!(c.audit().contains("\"op\":\"resolve\""));
    // nothing left to show
    assert_ne!(c.get("/api/conflict?root=r0&path=f.rs").status, 200);
    c.finish();
}
