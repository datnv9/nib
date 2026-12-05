//! /api/structured: CSV/TSV pages, tree shapes for json/jsonl/yaml/toml, lazy nodes, limits, confinement.
mod common;
use common::*;
use serde_json::Value;

fn fixture(name: &str) -> std::path::PathBuf {
    let d = tmpdir(name);
    std::fs::write(d.join("a.csv"), "name,age\nann,30\nbob,\"4,1\"\n").unwrap();
    std::fs::write(d.join("a.tsv"), "x\ty\n1\t2\n").unwrap();
    std::fs::write(d.join("semi.csv"), "a;b;c\n1;2;3\n").unwrap();
    std::fs::write(d.join("a.json"), r#"{"a":1,"b":[true,null,"s"],"c":{"d":"x"}}"#).unwrap();
    std::fs::write(d.join("a.jsonc"), "{\n // c\n \"a\": 1,\n}\n").unwrap();
    std::fs::write(d.join("a.jsonl"), "{\"a\":1}\n{\"a\":2}\n").unwrap();
    std::fs::write(d.join("a.yaml"), "k: v\nlist:\n  - 1\n  - 2\n").unwrap();
    std::fs::write(d.join("a.toml"), "[t]\nx = 1\ny = \"z\"\n").unwrap();
    std::fs::write(d.join("bad.json"), "{\"a\": 1,\n \"b\": }").unwrap();
    std::fs::write(d.join("bad.yaml"), "a: [1, 2\nb: : :\n").unwrap();
    std::fs::write(d.join("bad.toml"), "a = \n").unwrap();
    std::fs::write(d.join(".env"), "SECRET=1\n").unwrap();
    std::fs::write(d.join("secrets.json"), "{\"k\":\"SECRETDATA\"}").unwrap();
    std::fs::write(d.join("note.txt"), "hello").unwrap();
    d
}

fn api(a: std::net::SocketAddr, q: &str) -> Resp {
    bearer(a, &format!("/api/structured?root=r0&{q}"), TOKEN)
}

#[test]
fn file_kind_and_format() {
    let d = fixture("st-kind");
    let s = start(&d);
    let a = s.addr;
    for (n, kind, fmt) in [("a.csv", "csv", "csv"), ("a.tsv", "csv", "tsv"), ("a.json", "tree", "json"), ("a.jsonc", "tree", "jsonc"), ("a.jsonl", "tree", "jsonl"), ("a.yaml", "tree", "yaml"), ("a.toml", "tree", "toml")] {
        let j = bearer(a, &format!("/api/file?root=r0&path={n}"), TOKEN).json();
        assert_eq!(j["kind"], kind, "{n}");
        assert_eq!(j["format"], fmt, "{n}");
        assert!(j["lines"].as_array().unwrap().len() >= 1, "source lines kept for {n}");
    }
    let j = bearer(a, "/api/file?root=r0&path=note.txt", TOKEN).json();
    assert_eq!(j["kind"], "text");
    assert!(j.get("format").is_none());
    s.stop();
    s.wait();
}

#[test]
fn csv_shape_paging_and_delims() {
    let d = fixture("st-csv");
    let mut big = String::from("id,v\n");
    for i in 0..2500 {
        big.push_str(&format!("{i},val{i}\n"));
    }
    std::fs::write(d.join("big.csv"), big).unwrap();
    let s = start(&d);
    let a = s.addr;
    let j = api(a, "path=a.csv").json();
    assert_eq!(j["format"], "csv");
    assert_eq!(j["headers"], serde_json::json!(["name", "age"]));
    assert_eq!(j["rows"], serde_json::json!([["ann", "30"], ["bob", "4,1"]]));
    assert_eq!(j["cols"], 2);
    assert_eq!(j["total"], 2);
    assert_eq!(j["truncated"], false);
    assert_eq!(j["delim"], ",");
    assert_eq!(api(a, "path=a.tsv").json()["delim"], "\t");
    assert_eq!(api(a, "path=semi.csv").json()["delim"], ";");
    // paging: default 200, max 1000, from offset
    let j = api(a, "path=big.csv").json();
    assert_eq!(j["rows"].as_array().unwrap().len(), 200);
    assert_eq!(j["total"], 2500);
    assert_eq!(api(a, "path=big.csv&count=999999").json()["rows"].as_array().unwrap().len(), 1000);
    let j = api(a, "path=big.csv&from=2400&count=500").json();
    assert_eq!(j["rows"].as_array().unwrap().len(), 100);
    assert_eq!(j["rows"][0][0], "2400");
    assert_eq!(api(a, "path=big.csv&from=99999").json()["rows"].as_array().unwrap().len(), 0);
    s.stop();
    s.wait();
}

fn find<'a>(n: &'a Value, key: &str) -> &'a Value {
    n["c"].as_array().unwrap().iter().find(|c| c["k"] == key).unwrap_or_else(|| panic!("no key {key}"))
}

#[test]
fn tree_shapes() {
    let d = fixture("st-tree");
    let s = start(&d);
    let a = s.addr;
    let j = api(a, "path=a.json").json();
    assert_eq!(j["format"], "json");
    assert_eq!(j["truncated"], false);
    assert!(j["error"].is_null());
    let r = &j["root"];
    assert_eq!(r["t"], "object");
    assert_eq!(r["n"], 3);
    assert_eq!(r["p"], "");
    assert!(r["k"].is_null());
    let ks: Vec<&str> = r["c"].as_array().unwrap().iter().map(|c| c["k"].as_str().unwrap()).collect();
    assert_eq!(ks, ["a", "b", "c"], "key order kept");
    assert_eq!(find(r, "a")["t"], "num");
    assert_eq!(find(r, "a")["v"], "1");
    assert_eq!(find(r, "a")["p"], "/a");
    let b = find(r, "b");
    assert_eq!(b["t"], "array");
    assert_eq!(b["n"], 3);
    assert_eq!(b["c"][0]["t"], "bool");
    assert_eq!(b["c"][1]["t"], "null");
    assert_eq!(b["c"][2]["v"], "s");
    assert!(b["c"][2]["k"].is_null());
    assert_eq!(b["c"][2]["p"], "/b/2");
    assert_eq!(find(find(r, "c"), "d")["p"], "/c/d");
    // other formats
    let j = api(a, "path=a.jsonc").json();
    assert!(j["error"].is_null(), "{j}");
    assert_eq!(find(&j["root"], "a")["v"], "1");
    let j = api(a, "path=a.jsonl").json();
    assert_eq!(j["root"]["t"], "array");
    assert_eq!(j["root"]["n"], 2);
    let j = api(a, "path=a.yaml").json();
    assert_eq!(j["format"], "yaml");
    assert_eq!(find(&j["root"], "k")["v"], "v");
    assert_eq!(find(&j["root"], "list")["n"], 2);
    let j = api(a, "path=a.toml").json();
    assert_eq!(j["format"], "toml");
    assert_eq!(find(find(&j["root"], "t"), "y")["v"], "z");
    s.stop();
    s.wait();
}

#[test]
fn malformed_input_returns_error_object() {
    let d = fixture("st-bad");
    let s = start(&d);
    let a = s.addr;
    for n in ["bad.json", "bad.yaml", "bad.toml"] {
        let r = api(a, &format!("path={n}"));
        assert_eq!(r.status, 200, "{n}: {}", r.text());
        let j = r.json();
        let e = &j["error"];
        assert!(e["line"].as_u64().unwrap() >= 1, "{n}: {e}");
        assert!(e["col"].is_u64());
        assert!(!e["msg"].as_str().unwrap().is_empty());
        assert!(j["root"].is_object());
    }
    // random bytes never 500
    let junk: Vec<u8> = (0..4000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    for n in ["j1.json", "j2.yaml", "j3.toml", "j4.csv", "j5.jsonl"] {
        std::fs::write(d.join(n), &junk).unwrap();
        assert_eq!(api(a, &format!("path={n}")).status, 200, "{n}");
    }
    s.stop();
    s.wait();
}

#[test]
fn lazy_nodes_depth_and_budget() {
    let d = fixture("st-lazy");
    // depth 12 chain
    let mut deep = String::new();
    for _ in 0..12 {
        deep.push_str("{\"n\":");
    }
    deep.push_str("\"leaf\"");
    deep.push_str(&"}".repeat(12));
    std::fs::write(d.join("deep.json"), deep).unwrap();
    // 3000 objects x 7 nodes => over 5000 node budget
    let items: Vec<String> = (0..3000).map(|i| format!("{{\"id\":{i},\"o\":{{\"z\":1,\"y\":2,\"x\":3,\"w\":4}}}}")).collect();
    std::fs::write(d.join("many.json"), format!("[{}]", items.join(","))).unwrap();
    // one array of 2500 scalars => child page cut
    let nums: Vec<String> = (0..2500).map(|i| i.to_string()).collect();
    std::fs::write(d.join("nums.json"), format!("{{\"a\":[{}]}}", nums.join(","))).unwrap();
    let s = start(&d);
    let a = s.addr;

    let j = api(a, "path=deep.json").json();
    let mut n = &j["root"];
    let mut depth = 0;
    while let Some(c) = n["c"].as_array() {
        n = &c[0];
        depth += 1;
    }
    assert!(n["lazy"] == true, "chain ends in a lazy stub: {n}");
    assert!(depth <= 7, "{depth}");
    assert!(n.get("c").is_none());
    let p = n["p"].as_str().unwrap().to_string();
    assert_eq!(p.matches("/n").count(), depth);
    let r = api(a, &format!("path=deep.json&node={}", url_enc(&p))).json();
    assert_eq!(r["p"], p.as_str());
    assert_eq!(r["c"].as_array().unwrap().len(), 1);
    assert_eq!(r["c"][0]["k"], "n");
    // fully fetching the rest by following lazy stubs reaches the leaf
    let mut cur = r["c"][0].clone();
    let mut guard = 0;
    loop {
        if cur["lazy"] == true {
            let r = api(a, &format!("path=deep.json&node={}", url_enc(cur["p"].as_str().unwrap()))).json();
            cur = r["c"][0].clone();
        } else if let Some(c) = cur["c"].as_array() {
            cur = c[0].clone();
        } else {
            break;
        }
        guard += 1;
        assert!(guard < 30);
    }
    assert_eq!(cur["v"], "leaf");

    // node budget
    let j = api(a, "path=many.json").json();
    let c = j["root"]["c"].as_array().unwrap();
    assert_eq!(c.len(), 1000, "children page cap");
    assert_eq!(j["root"]["n"], 3000);
    let lazy = c.iter().filter(|x| x["lazy"] == true).count();
    assert!(lazy > 0, "budget exhausted -> lazy stubs");
    assert!(j.to_string().len() < 2 * 1024 * 1024);
    // child paging through node=
    let r = api(a, "path=many.json&node=&from=1000").json();
    assert_eq!(r["total"], 3000);
    assert_eq!(r["from"], 1000);
    assert_eq!(r["c"].as_array().unwrap().len(), 1000);
    assert_eq!(r["c"][0]["p"], "/1000");
    let r = api(a, "path=nums.json&node=%2Fa&from=2000").json();
    assert_eq!(r["c"].as_array().unwrap().len(), 500);
    assert_eq!(r["c"][0]["v"], "2000");
    // missing node
    assert_eq!(api(a, "path=deep.json&node=%2Fnope").status, 404);
    s.stop();
    s.wait();
}

#[test]
fn five_mb_cap() {
    let d = fixture("st-cap");
    // csv > 5 MB
    let mut s5 = String::from("a,b\n");
    while s5.len() < 6 * 1024 * 1024 {
        s5.push_str("0123456789,abcdefghij\n");
    }
    std::fs::write(d.join("huge.csv"), &s5).unwrap();
    // json > 5 MB
    let mut j5 = String::from("[");
    while j5.len() < 6 * 1024 * 1024 {
        j5.push_str("\"0123456789abcdef\",");
    }
    j5.push_str("1]");
    std::fs::write(d.join("huge.json"), &j5).unwrap();
    let s = start(&d);
    let a = s.addr;
    let r = api(a, "path=huge.csv");
    assert_eq!(r.status, 200);
    let j = r.json();
    assert_eq!(j["truncated"], true);
    assert!(j["total"].as_u64().unwrap() < 6 * 1024 * 1024 / 20);
    assert!(r.body.len() < 2 * 1024 * 1024);
    let r = api(a, "path=huge.json");
    assert_eq!(r.status, 200);
    let j = r.json();
    assert_eq!(j["truncated"], true);
    assert!(j["error"]["msg"].as_str().unwrap().contains("5 MB"), "{}", j["error"]);
    assert!(r.body.len() < 2 * 1024 * 1024);
    s.stop();
    s.wait();
}

#[test]
fn confinement_blocklist_and_kind_checks() {
    let d = fixture("st-sec");
    let outside = tmpdir("st-sec-out");
    std::fs::write(outside.join("o.json"), "{\"o\":1}").unwrap();
    let s = start(&d);
    let a = s.addr;
    assert_eq!(api(a, "path=.env").status, 403);
    assert_eq!(api(a, "path=secrets.json").status, 403);
    assert!(!api(a, "path=secrets.json").text().contains("SECRETDATA"));
    assert_eq!(api(a, "path=secrets.json&node=%2Fk").status, 403);
    for p in ["../x.json", "..%2Fo.json", "%2e%2e/o.json", "C%3A%2Fwindows%2Fwin.ini", "%2Fetc%2Fpasswd"] {
        let r = api(a, &format!("path={p}"));
        assert!(matches!(r.status, 400 | 403 | 404), "{p}: {}", r.status);
        assert!(!r.text().contains("\"o\""));
    }
    let out = outside.join("o.json").to_string_lossy().replace('\\', "/");
    assert!(matches!(api(a, &format!("path={}", url_enc(&out))).status, 400 | 403 | 404));
    assert_eq!(api(a, "path=note.txt").status, 415);
    assert_eq!(api(a, "path=missing.json").status, 404);
    assert!(matches!(bearer(a, "/api/structured?root=r0", TOKEN).status, 400 | 404));
    assert_eq!(bearer(a, "/api/structured?root=zz&path=a.json", TOKEN).status, 404);
    // auth required
    assert_eq!(get(a, "/api/structured?root=r0&path=a.json", &[]).status, 401);
    // wrong method
    assert_eq!(send(a, "POST", "/api/structured?root=r0&path=a.json", &[("Authorization", &format!("Bearer {TOKEN}"))], Some("")).status, 405);
    s.stop();
    s.wait();
    let _ = std::fs::remove_dir_all(&outside);
}
