use nib_md::*;
use std::path::Path;

fn names(n: &Node) -> Vec<&str> {
    n.children.iter().map(|c| c.key.as_deref().unwrap_or("")).collect()
}

// ---- CSV ----
#[test]
fn csv_basic_header_and_quotes() {
    let t = parse_csv("\u{feff}name,age,note\r\n\"Smith, J\",42,\"line1\nline2\"\r\nBob,7,\"say \"\"hi\"\"\"\r\n", &CsvOpts::default());
    assert_eq!(t.delim, b',');
    assert_eq!(t.headers.as_deref(), Some(&["name".to_string(), "age".into(), "note".into()][..]));
    assert_eq!(t.rows.len(), 2);
    assert_eq!(t.rows[0], ["Smith, J", "42", "line1\nline2"]);
    assert_eq!(t.rows[1][2], "say \"hi\"");
    assert!(!t.truncated);
}
#[test]
fn csv_delims_and_ragged() {
    assert_eq!(parse_csv("a;b;c\n1;2;3\n", &CsvOpts::default()).delim, b';');
    assert_eq!(parse_csv("a\tb\n1\t2\n", &CsvOpts::default()).delim, b'\t');
    assert_eq!(parse_csv("a|b\n1|2\n", &CsvOpts::default()).delim, b'|');
    let t = parse_csv("a,b,c\n1\n1,2,3,4\n", &CsvOpts::default());
    assert_eq!(t.cols, 4);
    assert!(t.rows.iter().all(|r| r.len() == 4));
    assert_eq!(t.headers.as_ref().unwrap().len(), 4);
}
#[test]
fn csv_header_heuristic_and_override() {
    let t = parse_csv("1,2\n3,4\n", &CsvOpts::default());
    assert!(t.headers.is_none());
    assert_eq!(t.rows.len(), 2);
    let t = parse_csv("1,2\n3,4\n", &CsvOpts { has_header: Some(true), delim: Some(b',') });
    assert!(t.headers.is_some());
    let t = parse_csv("a,b\nc,d\n", &CsvOpts { has_header: Some(false), delim: None });
    assert!(t.headers.is_none() && t.rows.len() == 2);
}
#[test]
fn csv_limits() {
    let mut s = String::new();
    for i in 0..200_500 {
        s.push_str(&format!("{i},x\n"));
    }
    let t = parse_csv(&s, &CsvOpts { has_header: Some(false), delim: None });
    assert_eq!(t.rows.len(), 200_000);
    assert!(t.truncated);
    let big = format!("a,{}\n", "é".repeat(5000));
    let t = parse_csv(&big, &CsvOpts { has_header: Some(false), delim: Some(b',') });
    assert_eq!(t.rows[0][1].chars().count(), 4096);
    assert!(t.truncated);
    let huge = "x,".repeat(3 * 1024 * 1024);
    let t = parse_csv(&huge, &CsvOpts::default());
    assert!(t.truncated);
}
#[test]
fn csv_empty_and_garbage() {
    let t = parse_csv("", &CsvOpts::default());
    assert!(t.rows.is_empty() && t.cols == 0);
    let t = parse_csv("\"unterminated,1\n2", &CsvOpts::default());
    assert_eq!(t.rows.len(), 1);
}

// ---- JSON ----
#[test]
fn json_happy_order_paths() {
    let t = parse_json(r#"{"z":1,"a":[true,null,"s"],"m/n~":{"k":1.5}}"#);
    assert!(t.error.is_none());
    assert_eq!(names(&t.root), ["z", "a", "m/n~"]);
    assert_eq!(t.root.kind, Kind::Object);
    assert_eq!(t.root.path, "");
    let a = &t.root.children[1];
    assert_eq!((a.kind, a.len, a.path.as_str()), (Kind::Array, 3, "/a"));
    assert_eq!(a.children[0].kind, Kind::Bool);
    assert_eq!(a.children[1].kind, Kind::Null);
    assert_eq!(a.children[2].path, "/a/2");
    assert_eq!(t.root.children[2].children[0].path, "/m~1n~0/k");
    assert_eq!(t.root.children[2].children[0].kind, Kind::Num);
}
#[test]
fn json_error_line_col() {
    let t = parse_json("{\n  \"a\": 1,\n  \"b\": ]\n}");
    let e = t.error.unwrap();
    assert_eq!(e.line, 3);
    assert!(e.col > 0 && !e.msg.is_empty());
}
#[test]
fn jsonc_comments_trailing_commas() {
    let t = parse_json("{\n // c\n \"a\": [1,2,], /* x */ \"b\": \"//not\",\n}\n");
    assert!(t.error.is_none(), "{:?}", t.error);
    assert_eq!(names(&t.root), ["a", "b"]);
    assert_eq!(t.root.children[1].preview, "//not");
}
#[test]
fn jsonl_rows_and_error() {
    let t = parse_jsonl("{\"a\":1}\n\n{\"a\":2}\n");
    assert!(t.error.is_none());
    assert_eq!((t.root.kind, t.root.children.len()), (Kind::Array, 2));
    assert_eq!(t.root.children[1].path, "/1");
    let t = parse_jsonl("{\"a\":1}\n{bad}\n");
    assert_eq!(t.error.unwrap().line, 2);
    assert_eq!(t.root.children.len(), 1);
}
#[test]
fn json_depth_cap_no_overflow() {
    let d = 100;
    let s = format!("{}1{}", "[".repeat(d), "]".repeat(d));
    let t = parse_json(&s);
    assert!(t.error.is_none());
    assert!(t.truncated);
    let mut depth = 0;
    let mut n = &t.root;
    while let Some(c) = n.children.first() {
        n = c;
        depth += 1;
    }
    assert!(depth <= 64, "{depth}");
    // absurd nesting: error, not a stack overflow
    let s = "[".repeat(200_000);
    assert!(parse_json(&s).error.is_some());
    let s = format!("{}1{}", "{\"a\":".repeat(100_000), "}".repeat(100_000));
    assert!(parse_json(&s).error.is_some());
}
#[test]
fn json_node_limit_and_preview_cut() {
    let s = format!("[{}0]", "0,".repeat(250_000));
    let t = parse_json(&s);
    assert!(t.truncated);
    assert!(t.root.children.len() <= 200_000);
    assert_eq!(t.root.len, 250_001);
    let t = parse_json(&format!("\"{}\"", "x".repeat(10_000)));
    assert_eq!(t.root.preview.chars().count(), 2001);
}
#[test]
fn too_big_input() {
    let s = " ".repeat(5 * 1024 * 1024 + 1);
    for t in [parse_json(&s), parse_yaml(&s), parse_toml(&s), parse_jsonl(&s)] {
        assert!(t.truncated && t.error.is_some());
    }
}

// ---- YAML ----
#[test]
fn yaml_happy_order_types() {
    let t = parse_yaml("z: 1\na:\n  - true\n  - ~\n  - 'x'\n  - 2.5\nm: {k: v}\nq: \"5\"\n");
    assert!(t.error.is_none(), "{:?}", t.error);
    assert_eq!(names(&t.root), ["z", "a", "m", "q"]);
    let a = &t.root.children[1];
    let k: Vec<Kind> = a.children.iter().map(|c| c.kind).collect();
    assert_eq!(k, [Kind::Bool, Kind::Null, Kind::Str, Kind::Num]);
    assert_eq!(t.root.children[3].kind, Kind::Str);
    assert_eq!(t.root.children[2].children[0].path, "/m/k");
}
#[test]
fn yaml_multi_doc() {
    let t = parse_yaml("a: 1\n---\nb: 2\n---\n- x\n");
    assert_eq!((t.root.kind, t.root.children.len()), (Kind::Array, 3));
    assert_eq!(t.root.children[1].children[0].path, "/1/b");
    let t = parse_yaml("a: 1\n");
    assert_eq!(t.root.kind, Kind::Object);
    assert_eq!(parse_yaml("").root.kind, Kind::Null);
}
#[test]
fn yaml_anchors_aliases() {
    let t = parse_yaml("base: &b {x: 1, y: [1,2]}\ncopy: *b\nlist: [*b, *b]\n");
    assert!(t.error.is_none(), "{:?}", t.error);
    let copy = &t.root.children[1];
    assert_eq!(names(copy), ["x", "y"]);
    assert_eq!(copy.children[1].path, "/copy/y");
    assert_eq!(t.root.children[2].children[1].children[0].path, "/list/1/x");
    assert!(!t.truncated);
}
#[test]
fn yaml_billion_laughs() {
    let mut s = String::from("a: &a0 [lol,lol,lol,lol,lol,lol,lol,lol,lol]\n");
    for i in 1..=12 {
        let p = i - 1;
        s.push_str(&format!("l{i}: &a{i} [*a{p},*a{p},*a{p},*a{p},*a{p},*a{p},*a{p},*a{p},*a{p}]\n"));
    }
    let t = parse_yaml(&s);
    assert!(t.truncated);
    assert!(t.root.flatten().len() <= 200_100);
}
#[test]
fn yaml_error_line_col() {
    let t = parse_yaml("a: 1\nb: [1, 2\nc: 3\n");
    let e = t.error.unwrap();
    assert!(e.line >= 2, "{e:?}");
    assert!(e.col >= 1 && !e.msg.is_empty());
}
#[test]
fn yaml_deep_nesting() {
    let s = format!("{}1{}", "[".repeat(100), "]".repeat(100));
    let t = parse_yaml(&s);
    assert!(t.truncated);
    let mut depth = 0;
    let mut n = &t.root;
    while let Some(c) = n.children.first() {
        n = c;
        depth += 1;
    }
    assert!(depth <= 64);
    let _ = parse_yaml(&"[".repeat(200_000));
    let _ = parse_yaml(&"- ".repeat(50_000));
    let deep_block: String = (0..5000).map(|i| format!("{}- \n", " ".repeat(i))).collect();
    let _ = parse_yaml(&deep_block);
}

// ---- TOML ----
#[test]
fn toml_happy_order() {
    let t = parse_toml("zeta = 1\nalpha = \"x\"\nd = 1979-05-27\n[tbl]\nk = [1, 2]\n[[arr]]\nn = true\n");
    assert!(t.error.is_none(), "{:?}", t.error);
    assert_eq!(names(&t.root), ["zeta", "alpha", "d", "tbl", "arr"]);
    assert_eq!(t.root.children[2].kind, Kind::Str);
    assert_eq!(t.root.children[3].children[0].path, "/tbl/k");
    assert_eq!(t.root.children[4].children[0].children[0].path, "/arr/0/n");
}
#[test]
fn toml_error_line_col() {
    let t = parse_toml("a = 1\nb = = 2\n");
    let e = t.error.unwrap();
    assert_eq!(e.line, 2);
    assert!(e.col >= 1);
}
#[test]
fn toml_deep_no_overflow() {
    let s = format!("a = {}1{}", "[".repeat(100_000), "]".repeat(100_000));
    let _ = parse_toml(&s);
    let s = format!("a = {}1{}", "[".repeat(100), "]".repeat(100));
    let t = parse_toml(&s);
    assert!(t.error.is_some() || t.truncated);
}

// ---- search / detect / mermaid ----
#[test]
fn search_helpers() {
    let t = parse_json(r#"{"Name":"Alice","tags":["x","alice2"],"n":1}"#);
    let hits = t.search("ALICE", 10);
    assert_eq!(hits.iter().map(|n| n.path.as_str()).collect::<Vec<_>>(), ["/Name", "/tags/1"]);
    assert_eq!(t.search("name", 10)[0].path, "/Name");
    assert!(t.search("", 10).is_empty());
    assert_eq!(t.search("alice", 1).len(), 1);
    assert!(t.root.children[0].matches("lic"));
    assert_eq!(t.root.flatten().len(), 6);
}
#[test]
fn detect() {
    for (p, k) in [
        ("a.CSV", Structured::Csv),
        ("a.tsv", Structured::Tsv),
        ("a.json", Structured::Json),
        ("a.jsonc", Structured::Jsonc),
        ("a.jsonl", Structured::JsonLines),
        ("a.ndjson", Structured::JsonLines),
        ("a.yml", Structured::Yaml),
        ("a.yaml", Structured::Yaml),
        ("a.toml", Structured::Toml),
        ("a.mmd", Structured::Mermaid),
        ("a.mermaid", Structured::Mermaid),
    ] {
        assert_eq!(detect_kind(Path::new(p)), Some(k), "{p}");
    }
    assert_eq!(detect_kind(Path::new("a.txt")), None);
    assert_eq!(detect_kind(Path::new("noext")), None);
    assert!(parse_tree(Structured::Csv, "").is_none());
    assert!(parse_tree(Structured::Yaml, "a: 1").is_some());
}
#[test]
fn mermaid() {
    assert!(is_mermaid_lang("mermaid") && is_mermaid_lang("MMD") && is_mermaid_lang("mermaid title=x"));
    assert!(!is_mermaid_lang("rust") && !is_mermaid_lang(""));
    let doc = parse_markdown("```mermaid\ngraph TD; A-->B\n```\n\n> ```mmd\n> pie\n> ```\n\n- ```mermaid\n  flowchart LR\n  ```\n\n```rust\nfn x(){}\n```\n");
    let m = extract_mermaid(&doc);
    assert_eq!(m.len(), 3, "{m:?}");
    assert!(m[0].text.contains("A-->B") && m[0].line == 1);
}

// ---- fuzz-ish ----
#[test]
fn random_bytes_no_panic() {
    let mut x: u64 = 0x1234_5678_9abc_def1;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let alphabet = b"{}[]\":,-#&*!|>'\n \t0a1.~?%@`\\/=_";
    for round in 0..400 {
        let len = (next() % 300) as usize;
        let bytes: Vec<u8> = (0..len)
            .map(|_| if round % 2 == 0 { (next() & 0xff) as u8 } else { alphabet[(next() % alphabet.len() as u64) as usize] })
            .collect();
        let s = String::from_utf8_lossy(&bytes).into_owned();
        let _ = parse_json(&s);
        let _ = parse_jsonl(&s);
        let _ = parse_yaml(&s);
        let _ = parse_toml(&s);
        let _ = parse_csv(&s, &CsvOpts::default());
    }
}

fn total_bytes(n: &Node) -> usize {
    n.flatten().iter().map(|x| x.preview.len() + x.key.as_ref().map_or(0, |k| k.len()) + 64).sum()
}

#[test]
fn yaml_alias_key_amplification_bounded() {
    let big = "x".repeat(1900);
    let mut s = format!("? &k \"{big}\"\n: 1\n");
    let mut i = 0;
    while s.len() < 700_000 {
        s.push_str(&format!("? *k\n: {i}\n"));
        i += 1;
    }
    let t0 = std::time::Instant::now();
    let t = parse_yaml(&s);
    assert!(t0.elapsed().as_secs_f64() < 1.0, "{:?}", t0.elapsed());
    assert!(total_bytes(&t.root) < 100_000_000);
}

#[test]
fn yaml_nested_anchor_amplification_bounded() {
    let big = "y".repeat(1900);
    let mut s = format!("l0: &a0 [\"{big}\", \"{big}\"]\n");
    for i in 1..300 {
        let p = i - 1;
        s.push_str(&format!("l{i}: &a{i} [*a{p}, *a{p}, *a{p}, *a{p}]\n"));
    }
    let mut v = String::from("v: [");
    while s.len() + v.len() < 330_000 {
        v.push_str("*a299, *a298, ");
    }
    v.push_str("*a0]\n");
    s.push_str(&v);
    let t0 = std::time::Instant::now();
    let t = parse_yaml(&s);
    assert!(t0.elapsed().as_secs_f64() < 1.0, "{:?}", t0.elapsed());
    assert!(total_bytes(&t.root) < 100_000_000);
    assert!(t.truncated);
}
