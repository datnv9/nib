mod common;
use common::*;
use serde_json::Value;

fn fixture(name: &str) -> std::path::PathBuf {
    let d = tmpdir(name);
    std::fs::create_dir_all(d.join("src")).unwrap();
    std::fs::write(d.join("src/main.rs"), "fn main() {\n    println!(\"hi\");\n}\n").unwrap();
    std::fs::write(d.join("readme.md"), "# Title\n\nhello [js](javascript:alert(1)) [ok](https://example.com)\n\n![remote](http://evil.example/x.png)\n![local](pic.png)\n").unwrap();
    std::fs::write(d.join("pic.png"), b"\x89PNG\r\n\x1a\nfake").unwrap();
    std::fs::write(d.join("v.svg"), "<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>").unwrap();
    std::fs::write(d.join("page.html"), "<html><head><title>T</title></head><body><h1>Hi</h1><script>alert(1)</script><a href=\"javascript:x\">bad</a></body></html>").unwrap();
    std::fs::write(d.join(".env"), "SECRET=hunter2\n").unwrap();
    std::fs::write(d.join("server.pem"), "-----BEGIN-----\n").unwrap();
    std::fs::write(d.join("bin.dat"), [0u8, 1, 2, 3, 0, 0]).unwrap();
    std::fs::write(d.join("crlf.txt"), "a\r\nb\r\nc").unwrap();
    let u16: Vec<u8> = "hi\nyo".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    std::fs::write(d.join("u16.txt"), [&[0xFFu8, 0xFE][..], &u16[..]].concat()).unwrap();
    let mut big = String::new();
    for i in 1..=3000 {
        big.push_str(&format!("line {i}\n"));
    }
    std::fs::write(d.join("big.txt"), big).unwrap();
    d
}

#[test]
fn file_paging_kinds_and_encodings() {
    let d = fixture("file");
    let s = start(&d);
    let a = s.addr;
    let f = |q: &str| bearer(a, &format!("/api/file?root=r0&{q}"), TOKEN).json();
    let j = f("path=src/main.rs");
    println!("{j}");
    assert_eq!(j["kind"], "text");
    assert_eq!(j["lines"][1], "    println!(\"hi\");");
    let j = f("path=big.txt");
    assert!(j["lines"].as_array().unwrap().len() <= 2000);
    assert_eq!(j["truncated"], true);
    let j = f("path=big.txt&from=2501&count=5000");
    assert_eq!(j["lines"][0], "line 2501");
    let j = f("path=crlf.txt");
    assert_eq!(j["lines"], serde_json::json!(["a", "b", "c"]));
    let j = f("path=u16.txt");
    assert_eq!(j["lines"], serde_json::json!(["hi", "yo"]));
    assert_eq!(f("path=bin.dat")["kind"], "binary");
    assert_eq!(f("path=pic.png")["kind"], "image");
    assert_eq!(f("path=readme.md")["kind"], "markdown");
    assert_eq!(f("path=page.html")["kind"], "html");
    assert!(matches!(bearer(a, "/api/file?root=r0&path=src", TOKEN).status, 400 | 404));
    std::fs::write(d.join("long.txt"), "x".repeat(100_000)).unwrap();
    let j = f("path=long.txt");
    assert_eq!(j["lines"][0].as_str().unwrap().chars().count(), 4000);
    s.stop();
    s.wait();
}

#[test]
fn raw_images_only_and_svg_sandbox() {
    let d = fixture("raw");
    let s = start(&d);
    let a = s.addr;
    let r = bearer(a, "/raw?root=r0&path=pic.png", TOKEN);
    assert_eq!(r.status, 200);
    assert_eq!(r.header("content-type"), Some("image/png"));
    assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
    assert!(r.body.starts_with(b"\x89PNG"));
    let r = bearer(a, "/raw?root=r0&path=v.svg", TOKEN);
    assert_eq!(r.status, 200);
    assert_eq!(r.header("content-type"), Some("image/svg+xml"));
    assert_eq!(r.header("content-security-policy"), Some("default-src 'none'; style-src 'unsafe-inline'; img-src data:; sandbox"));
    for p in ["page.html", "readme.md", "src/main.rs", "bin.dat"] {
        assert_eq!(bearer(a, &format!("/raw?root=r0&path={}", url_enc(p)), TOKEN).status, 415, "{p}");
    }
    let r = bearer(a, "/api/file?root=r0&path=page.html", TOKEN);
    assert!(r.header("content-type").unwrap().starts_with("application/json"));
    s.stop();
    s.wait();
}

#[test]
fn render_markdown_and_html_json() {
    let d = fixture("render");
    let s = start(&d);
    let a = s.addr;
    let r = bearer(a, "/api/render?root=r0&path=readme.md", TOKEN);
    assert_eq!(r.status, 200, "{}", r.text());
    let j = r.json();
    let text = r.text();
    assert_eq!(j["blocks"][0]["t"], "heading");
    assert!(text.contains("https://example.com"));
    assert!(!text.contains("javascript:alert"));
    assert!(text.contains(r#""remote":"http://evil.example/x.png""#));
    assert!(text.contains("/raw?root=r0&path=pic.png"));
    let r = bearer(a, "/api/render?root=r0&path=page.html", TOKEN);
    assert_eq!(r.status, 200, "{}", r.text());
    assert!(!r.text().contains("alert(1)"));
    assert!(!r.text().contains("javascript:x"));
    assert_eq!(bearer(a, "/api/render?root=r0&path=src/main.rs", TOKEN).status, 415);
    s.stop();
    s.wait();
}

#[test]
fn git_endpoints() {
    let d = fixture("git");
    git(&d, &["init", "-q", "-b", "main"]);
    std::fs::write(d.join(".gitignore"), "ignored.log\n").unwrap();
    git(&d, &["add", "-f", "."]);
    git(&d, &["commit", "-q", "-m", "first commit"]);
    std::fs::write(d.join("src/main.rs"), "fn main() {\n    println!(\"changed\");\n}\n").unwrap();
    std::fs::write(d.join("staged.txt"), "new staged\n").unwrap();
    git(&d, &["add", "staged.txt"]);
    std::fs::write(d.join("untracked.txt"), "u1\nu2\n").unwrap();
    std::fs::write(d.join("ignored.log"), "x").unwrap();
    let s = start(&d);
    let a = s.addr;
    let g = |p: &str| bearer(a, p, TOKEN);
    let c = g("/api/changes?root=r0");
    assert_eq!(c.status, 200, "{}", c.text());
    let c = c.json();
    println!("{c}");
    assert!(c.to_string().contains("staged.txt"));
    assert!(c.to_string().contains("src/main.rs"));
    assert!(c.to_string().contains("untracked.txt"));
    assert!(!c.to_string().contains("ignored.log"));
    assert!(!c.to_string().contains(".env"), "blocked entries hidden from changes");
    let t = g("/api/tree?root=r0");
    assert_eq!(t.status, 200);
    let j = g("/api/diff?root=r0&path=src/main.rs").json();
    println!("{j}");
    assert!(j["unified"].as_str().unwrap().contains("+    println!(\"changed\");"));
    let j = g("/api/diff?root=r0&path=untracked.txt").json();
    assert!(j["unified"].as_str().unwrap().contains("+u1"), "{j}");
    assert!(!j["unified"].as_str().unwrap().contains(&d.to_string_lossy().replace('\\', "/")));
    let l = g("/api/log?root=r0&n=5").json();
    println!("{l}");
    assert!(l.to_string().contains("first commit"));
    let hash = l.as_object().and_then(|o| o.values().find_map(|v| v.as_array())).map(|a| a[0]["hash"].as_str().unwrap().to_string()).unwrap_or_else(|| l.as_array().unwrap()[0]["hash"].as_str().unwrap().to_string());
    let cm = g(&format!("/api/commit?root=r0&hash={hash}"));
    assert_eq!(cm.status, 200, "{}", cm.text());
    let cmt = cm.text();
    assert!(cmt.contains("src/main.rs"));
    assert!(!cmt.contains("\".env\"") && !cmt.contains("server.pem"), "secrets in commit hidden: {cmt}");
    let j = g(&format!("/api/diff?root=r0&commit={hash}")).text();
    assert!(!j.contains("hunter2") && !j.contains("BEGIN-----"), "blocked files filtered from commit diff");
    assert_eq!(g("/api/commit?root=r0&hash=deadbeefdeadbeef").status, 404);
    let j = g("/api/compare?rootA=r0&pathA=src/main.rs&rootB=r0&pathB=crlf.txt").json();
    assert!(j["unified"].as_str().unwrap().contains("diff --git"));
    assert!(!j["unified"].as_str().unwrap().contains(&d.to_string_lossy().replace('\\', "/")));
    s.stop();
    s.wait();
}

#[test]
fn git_hardening_ignores_repo_config_programs() {
    let d = fixture("githard");
    git(&d, &["init", "-q", "-b", "main"]);
    git(&d, &["add", "-f", "."]);
    git(&d, &["commit", "-q", "-m", "c"]);
    let marker = d.join("PWNED.txt");
    let script = if cfg!(windows) { format!("cmd /c echo x > {}", marker.display()) } else { format!("touch {}", marker.display()) };
    let script = script.replace('\\', "/");
    git(&d, &["config", "core.fsmonitor", &script]);
    git(&d, &["config", "diff.external", &script]);
    git(&d, &["config", "core.pager", &script]);
    git(&d, &["config", "diff.evil.textconv", &script]);
    std::fs::write(d.join(".gitattributes"), "*.rs diff=evil\n").unwrap();
    std::fs::write(d.join("src/main.rs"), "changed\n").unwrap();
    let s = start(&d);
    let a = s.addr;
    assert_eq!(bearer(a, "/api/changes?root=r0", TOKEN).status, 200);
    let j = bearer(a, "/api/diff?root=r0&path=src/main.rs", TOKEN).json();
    assert!(j["unified"].as_str().unwrap().contains("+changed"));
    assert_eq!(bearer(a, "/api/tree?root=r0", TOKEN).status, 200);
    assert!(!marker.exists(), "repo config must never execute a program");
    s.stop();
    s.wait();
}

#[test]
fn search_endpoint() {
    let d = fixture("search");
    git(&d, &["init", "-q", "-b", "main"]);
    std::fs::write(d.join(".gitignore"), "skipme/\n").unwrap();
    std::fs::create_dir_all(d.join("skipme")).unwrap();
    std::fs::write(d.join("skipme/x.txt"), "needle ignored\n").unwrap();
    std::fs::write(d.join("a.txt"), "Needle here\nno\nneedle again NEEDLE\n").unwrap();
    std::fs::write(d.join(".env.local"), "needle=secret\n").unwrap();
    let s = start(&d);
    let a = s.addr;
    let g = |q: &str| bearer(a, &format!("/api/search?root=r0&{q}"), TOKEN);
    let r = g("q=needle");
    assert_eq!(r.status, 200, "{}", r.text());
    let t = r.text();
    println!("{t}");
    assert!(t.contains("a.txt"));
    assert!(!t.contains("skipme") && !t.contains(".env"), "ignored/secret excluded");
    // every match on a line is listed in `ms` as [col, len] (characters)
    let j = g("q=needle").json();
    let l3 = j["hits"].as_array().unwrap().iter().find(|h| h["line"] == 3).expect("line 3");
    assert_eq!(l3["ms"], serde_json::json!([[1, 6], [14, 6]]));
    assert_eq!(g("q=").status, 400);
    assert_eq!(g("q=(&regex=1").status, 400);
    assert!(!g("q=hunter2").text().contains(".env"));
    let mut many = String::new();
    for _ in 0..800 {
        many.push_str("zzz\n");
    }
    std::fs::write(d.join("many.txt"), many).unwrap();
    let j = g("q=zzz").json();
    assert_eq!(j["truncated"], true);
    s.stop();
    s.wait();
}

#[test]
fn sqlite_endpoints() {
    let d = tmpdir("sqlite");
    {
        let c = rusqlite::Connection::open(d.join("t.db")).unwrap();
        c.execute_batch("create table people(id integer primary key, name text, pic blob); insert into people values (1,'ann',x'0102'),(2,'bob',null),(3,'cy',x'ff');").unwrap();
    }
    std::fs::write(d.join("fake.db"), "not a database at all").unwrap();
    let before = std::fs::read(d.join("t.db")).unwrap();
    let s = start(&d);
    let a = s.addr;
    let auth = format!("Bearer {TOKEN}");
    let g = |p: &str| bearer(a, p, TOKEN);
    let t = g("/api/sqlite/tables?root=r0&path=t.db");
    assert_eq!(t.status, 200, "{}", t.text());
    assert!(t.text().contains("people"));
    let p = g("/api/sqlite/page?root=r0&path=t.db&table=people&limit=2");
    assert_eq!(p.status, 200, "{}", p.text());
    println!("{}", p.text());
    assert_eq!(g("/api/sqlite/page?root=r0&path=t.db&table=nope").status, 400);
    assert_eq!(g("/api/sqlite/tables?root=r0&path=fake.db").status, 400);
    let q = |sql: &str| {
        let body = serde_json::json!({"root":"r0","path":"t.db","sql":sql}).to_string();
        send(a, "POST", "/api/sqlite/query", &[("Authorization", auth.as_str())], Some(&body))
    };
    let r = q("select id, name from people where id > 1 order by id");
    assert_eq!(r.status, 200, "{}", r.text());
    let j: Value = r.json();
    assert_eq!(j["rows"], serde_json::json!([[2, "bob"], [3, "cy"]]));
    for bad in ["delete from people", "drop table people", "insert into people values (9,'x',null)", "attach database 'x.db' as x", "pragma writable_schema=1", "select 1; select 2", "create table z(a)"] {
        assert_eq!(q(bad).status, 400, "{bad}");
    }
    assert_eq!(std::fs::read(d.join("t.db")).unwrap(), before, "database file untouched");
    assert_eq!(send(a, "POST", "/api/sqlite/query", &[("Authorization", auth.as_str())], Some("not json")).status, 400);
    s.stop();
    s.wait();
}

#[test]
fn git_filter_drivers_never_run() {
    let d = fixture("gitfilter");
    git(&d, &["init", "-q", "-b", "main"]);
    let marker = d.join("FILTERED.txt");
    let m = marker.display().to_string().replace('\\', "/");
    let script = format!("sh -c 'echo x > {m}; cat'");
    for n in ["evil", "other"] {
        for k in ["clean", "smudge", "process"] {
            git(&d, &["config", &format!("filter.{n}.{k}"), &script]);
        }
        git(&d, &["config", &format!("filter.{n}.required"), "true"]);
    }
    std::fs::write(d.join(".gitattributes"), "*.rs filter=evil\n").unwrap();
    std::fs::create_dir_all(d.join(".git/info")).unwrap();
    std::fs::write(d.join(".git/info/attributes"), "*.txt filter=other\n").unwrap();
    // commit with the filters neutralized, then dirty the tree
    let off: Vec<String> = ["evil", "other"].iter().flat_map(|n| ["clean", "smudge", "process"].iter().flat_map(move |k| ["-c".to_string(), format!("filter.{n}.{k}=")]).chain(["-c".to_string(), format!("filter.{n}.required=false")])).collect();
    let mut add: Vec<&str> = off.iter().map(|x| x.as_str()).collect();
    add.extend(["add", "-f", "."]);
    git(&d, &add);
    let mut com: Vec<&str> = off.iter().map(|x| x.as_str()).collect();
    com.extend(["commit", "-q", "-m", "c"]);
    git(&d, &com);
    let _ = std::fs::remove_file(&marker);
    std::fs::write(d.join("src/main.rs"), "changed\n").unwrap();
    std::fs::write(d.join("untracked.rs"), "new\n").unwrap();
    std::fs::write(d.join("untracked.txt"), "new\n").unwrap();
    let s = start(&d);
    let a = s.addr;
    for p in ["/api/tree?root=r0", "/api/changes?root=r0", "/api/diff?root=r0&path=src/main.rs", "/api/diff?root=r0&path=untracked.rs", "/api/diff?root=r0&path=untracked.txt", "/api/compare?rootA=r0&pathA=src/main.rs&rootB=r0&pathB=untracked.rs"] {
        let r = bearer(a, p, TOKEN);
        assert!(r.status == 200, "{p}: {}", r.status);
    }
    assert!(!marker.exists(), "filter drivers must never execute");
    s.stop();
    s.wait();
}

#[test]
fn commit_hash_must_be_a_commit() {
    let d = fixture("gitblob");
    git(&d, &["init", "-q", "-b", "main"]);
    git(&d, &["add", "-f", "."]);
    git(&d, &["commit", "-q", "-m", "c"]);
    let rev = |spec: &str| {
        let o = std::process::Command::new("git").args(["rev-parse", spec]).current_dir(&d).output().unwrap();
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    let blob = rev("HEAD:.env");
    let tree = rev("HEAD^{tree}");
    let commit = rev("HEAD");
    let s = start(&d);
    let a = s.addr;
    for h in [blob.clone(), blob[..10].to_string(), tree.clone(), tree[..10].to_string()] {
        for p in [format!("/api/commit?root=r0&hash={h}"), format!("/api/diff?root=r0&commit={h}")] {
            let r = bearer(a, &p, TOKEN);
            assert!(r.status == 404 || r.status == 400, "{p}: {}", r.status);
            assert!(!r.text().contains("hunter2"), "secret leaked via {p}");
        }
    }
    assert_eq!(bearer(a, &format!("/api/commit?root=r0&hash={}", &commit[..10]), TOKEN).status, 200);
    s.stop();
    s.wait();
}

#[test]
fn commit_diff_hides_quoted_and_renamed_secrets() {
    let d = fixture("gitquoted");
    git(&d, &["init", "-q", "-b", "main"]);
    std::fs::write(d.join("caf\u{e9} key.pem"), "PRIVATE-A\n").unwrap();
    std::fs::write(d.join("plain.txt"), "hello\n").unwrap();
    git(&d, &["add", "-f", "."]);
    git(&d, &["commit", "-q", "-m", "one"]);
    std::fs::write(d.join("new key.pem"), "PRIVATE-B
").unwrap();
    git(&d, &["mv", "-f", "plain.txt", "renamed.txt"]);
    git(&d, &["mv", "-f", "caf\u{e9} key.pem", "moved-key.pem"]);
    git(&d, &["add", "-f", "."]);
    git(&d, &["commit", "-q", "-m", "two"]);
    let o = std::process::Command::new("git").args(["rev-parse", "HEAD"]).current_dir(&d).output().unwrap();
    let h = String::from_utf8_lossy(&o.stdout).trim().to_string();
    let s = start(&d);
    let a = s.addr;
    let r = bearer(a, &format!("/api/diff?root=r0&commit={h}"), TOKEN);
    assert_eq!(r.status, 200);
    let t = r.text();
    assert!(!t.contains("PRIVATE-A") && !t.contains("PRIVATE-B"), "secret content leaked: {t}");
    let c = bearer(a, &format!("/api/commit?root=r0&hash={h}"), TOKEN).text();
    assert!(!c.contains("PRIVATE-A") && !c.contains("PRIVATE-B"), "secret content leaked: {c}");
    s.stop();
    s.wait();
}

#[test]
fn branches_log_ref_and_range() {
    let d = fixture("gitrange");
    git(&d, &["init", "-q", "-b", "main"]);
    git(&d, &["add", "-f", "."]);
    git(&d, &["commit", "-q", "-m", "base commit"]);
    git(&d, &["checkout", "-q", "-b", "feat/x"]);
    std::fs::write(d.join("src/main.rs"), "fn main() {
    println!(\"feature\");
}
").unwrap();
    std::fs::write(d.join("added.txt"), "one
").unwrap();
    std::fs::write(d.join(".env"), "SECRET=changed-secret
").unwrap();
    git(&d, &["add", "-f", "."]);
    git(&d, &["commit", "-q", "-m", "feature commit"]);
    // an unrelated branch (no common ancestor with main)
    git(&d, &["checkout", "-q", "--orphan", "lone"]);
    git(&d, &["rm", "-q", "-rf", "--cached", "."]);
    std::fs::write(d.join("lone.txt"), "lone
").unwrap();
    git(&d, &["add", "lone.txt"]);
    git(&d, &["commit", "-q", "-m", "lone"]);
    std::fs::remove_file(d.join("lone.txt")).unwrap();
    git(&d, &["checkout", "-q", "-f", "main"]);
    // main moves on after feat/x forked
    std::fs::write(d.join("mainonly.txt"), "m
").unwrap();
    git(&d, &["add", "mainonly.txt"]);
    git(&d, &["commit", "-q", "-m", "main only"]);
    let s = start(&d);
    let a = s.addr;
    let g = |p: &str| bearer(a, p, TOKEN);
    let b = g("/api/branches?root=r0");
    assert_eq!(b.status, 200, "{}", b.text());
    let b = b.json();
    assert_eq!(b["current"], "main");
    let names: Vec<&str> = b["local"].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["feat/x", "lone", "main"]);
    assert_eq!(b["remote"].as_array().unwrap().len(), 0);
    // log of another branch
    let l = g("/api/log?root=r0&ref=feat/x&n=5").text();
    assert!(l.contains("feature commit"), "{l}");
    assert!(!g("/api/log?root=r0&n=5").text().contains("feature commit"));
    for bad in ["-x", "--output=/tmp/nibweb-x", "HEAD:.env", "nope", "a%20b", "HEAD@%7B1%7D", "stash@%7B0%7D", "refs/notes/x", "refs/stash"] {
        let r = g(&format!("/api/log?root=r0&ref={bad}"));
        assert!(r.status == 400 || r.status == 404, "{bad}: {}", r.status);
    }
    // full names work, reflog / stash / notes namespaces do not
    assert!(g("/api/log?root=r0&ref=refs/heads/feat/x&n=5").text().contains("feature commit"));
    assert_eq!(g("/api/log?root=r0&ref=HEAD&n=5").status, 200);
    assert_eq!(g("/api/log?root=r0&ref=HEAD@%7B1%7D").status, 400);
    assert!(matches!(g("/api/log?root=r0&ref=refs/notes/x").status, 400 | 404));
    // range: files of main...feat/x, secrets hidden
    let paths_of = |q: &str| -> (Value, Vec<String>) {
        let r = g(&format!("/api/range?root=r0&{q}"));
        assert_eq!(r.status, 200, "{q}: {}", r.text());
        let j = r.json();
        let p = j["files"].as_array().unwrap().iter().map(|x| x["path"].as_str().unwrap().to_string()).collect();
        (j, p)
    };
    // all differences (default) also lists what main changed; mode=fork only what feat/x changed
    let (j, all) = paths_of("base=main&head=feat/x");
    assert_eq!(all, ["added.txt", "mainonly.txt", "src/main.rs"], "{j}");
    assert_eq!(j["fork"], false);
    let (r, paths) = paths_of("base=main&head=feat/x&mode=fork");
    assert_eq!(paths, ["added.txt", "src/main.rs"], "{r}");
    assert_eq!((r["fork"].clone(), r["fell"].clone()), (Value::Bool(true), Value::Bool(false)));
    assert!(r["commits"].as_u64().unwrap_or(0) >= 1, "{r}");
    assert_eq!(j["commits"], Value::Null);
    // the other way round: only what main changed since feat/x forked (one commit)
    let (m, mp) = paths_of("base=feat/x&head=main&mode=fork");
    assert_eq!((mp, m["commits"].as_u64()), (vec!["mainonly.txt".to_string()], Some(1)), "{m}");
    // no common ancestor: fork falls back to all differences
    let (j, p) = paths_of("base=main&head=lone&mode=fork");
    assert_eq!((j["fork"].clone(), j["fell"].clone()), (Value::Bool(false), Value::Bool(true)));
    assert!(p.contains(&"lone.txt".to_string()), "{j}");
    // against the working tree
    std::fs::write(d.join("mainonly.txt"), "m
edited
").unwrap();
    let (j, p) = paths_of("base=main&head=worktree");
    assert_eq!((p, j["head"].as_str()), (vec!["mainonly.txt".to_string()], Some("worktree")));
    let t = g("/api/diff?root=r0&base=main&head=worktree&path=mainonly.txt").json();
    assert!(t["unified"].as_str().unwrap().contains("+edited"), "{t}");
    assert_eq!(r["files"][0]["status"], "A");
    let (bh, hh) = (r["base"].as_str().unwrap(), r["head"].as_str().unwrap());
    assert_eq!((bh.len(), hh.len()), (40, 40));
    for (p, want) in [(format!("/api/diff?root=r0&base={bh}&head={hh}&mode=fork&path=src/main.rs"), "+    println!(\"feature\");"), ("/api/diff?root=r0&base=main&head=feat/x&mode=fork".to_string(), "+one")] {
        let t = g(&p);
        assert_eq!(t.status, 200, "{p}");
        let t = t.json()["unified"].as_str().unwrap().to_string();
        assert!(t.contains(want), "{t}");
        assert!(!t.contains("changed-secret"), "blocked file leaked in range diff");
    }
    assert_eq!(g("/api/diff?root=r0&base=main").status, 400);
    assert_eq!(g("/api/range?root=r0&base=main&head=-x").status, 400);
    assert_eq!(g("/api/range?root=r0&base=main&head=nope").status, 404);
    assert_eq!(g("/api/range?root=r0&base=main").status, 400);
    s.stop();
    s.wait();
}
