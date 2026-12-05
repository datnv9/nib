use nib_md::*;
use std::fs;

fn text_of(v: &[Inline]) -> String {
    let mut s = String::new();
    for i in v {
        match i {
            Inline::Text(t) | Inline::Code(t) => s.push_str(t),
            Inline::Emph(c) | Inline::Strong(c) | Inline::Strike(c) => s.push_str(&text_of(c)),
            Inline::Link { children, .. } => s.push_str(&text_of(children)),
            Inline::Image { alt, .. } => s.push_str(alt),
            Inline::Break => s.push('\n'),
        }
    }
    s
}

fn all_text(blocks: &[Block]) -> String {
    let mut s = String::new();
    for b in blocks {
        match b {
            Block::Heading { inlines, .. } | Block::Para { inlines, .. } => {
                s.push_str(&text_of(inlines));
                s.push('|');
            }
            Block::Code { text, .. } => s.push_str(text),
            Block::Quote(b) => s.push_str(&all_text(b)),
            Block::List { items, .. } => {
                for i in items {
                    s.push_str(&all_text(&i.blocks));
                }
            }
            Block::Table { head, rows, .. } => {
                for c in head.iter().chain(rows.iter().flatten()) {
                    s.push_str(&text_of(c));
                    s.push(',');
                }
            }
            _ => {}
        }
    }
    s
}

#[test]
fn md_basics() {
    let d = parse_markdown("# Title\n\nHello *em* **strong** ~~gone~~ `code` [l](http://x.y)\n\n---\n\n```rust\nfn a(){}\n```\n\n> quote\n\n![alt](a.png \"t\")\n");
    assert!(matches!(&d.blocks[0], Block::Heading { level: 1, line: 1, .. }));
    let Block::Para { inlines, line } = &d.blocks[1] else { panic!() };
    assert_eq!(*line, 3);
    assert!(inlines.iter().any(|i| matches!(i, Inline::Emph(_))));
    assert!(inlines.iter().any(|i| matches!(i, Inline::Strong(_))));
    assert!(inlines.iter().any(|i| matches!(i, Inline::Strike(_))));
    assert!(inlines.iter().any(|i| matches!(i, Inline::Code(c) if c == "code")));
    assert!(inlines.iter().any(|i| matches!(i, Inline::Link { href, .. } if href == "http://x.y")));
    assert_eq!(d.blocks[2], Block::Rule);
    assert!(matches!(&d.blocks[3], Block::Code { lang: Some(l), text, .. } if l == "rust" && text == "fn a(){}\n"));
    assert!(matches!(&d.blocks[4], Block::Quote(b) if b.len() == 1));
    assert_eq!(d.blocks[5], Block::Image { src: "a.png".into(), alt: "alt".into(), title: Some("t".into()) });
}

#[test]
fn md_lists_tasks_tables() {
    let d = parse_markdown("1. a\n2. b\n   - [x] done\n   - [ ] todo\n\n| a | b |\n|:-|-:|\n| 1 | 2 |\n");
    let Block::List { ordered: true, start: 1, items, .. } = &d.blocks[0] else { panic!("{:?}", d.blocks) };
    assert_eq!(items.len(), 2);
    let Block::List { items: sub, .. } = &items[1].blocks[1] else { panic!("{:?}", items[1]) };
    assert_eq!(sub[0].checked, Some(true));
    assert_eq!(sub[1].checked, Some(false));
    let Block::Table { align, head, rows, .. } = &d.blocks[1] else { panic!() };
    assert_eq!(align, &vec![Align::Left, Align::Right]);
    assert_eq!(head.len(), 2);
    assert_eq!(rows.len(), 1);
}

#[test]
fn md_autolink_and_html_strip() {
    let d = parse_markdown("see https://example.com/a. and <b>bold</b> <script>alert(1)</script>\n\n<div>hi <i>there</i></div>\n\n<!-- c -->\n");
    let t = all_text(&d.blocks);
    assert!(t.contains("bold"));
    assert!(t.contains("hi there"));
    assert!(!t.contains('<'));
    let Block::Para { inlines, .. } = &d.blocks[0] else { panic!() };
    assert!(inlines.iter().any(|i| matches!(i, Inline::Link { href, .. } if href == "https://example.com/a")));
}

#[test]
fn html_features() {
    let d = parse_html("<html><head><title> My &amp; Page </title><meta charset=utf-8><style>p{}</style></head><body>\
<h2>Head</h2><p>a <b>b</b> <i>i</i> <s>s</s> <code>c</code> <a href='http://z'>lnk</a><br>next</p><hr>\
<ul><li>one<li>two</ul><ol start=3><li>x</ol><blockquote><p>q</p></blockquote>\
<pre><code class=\"language-py\">\nprint(1)\n</code></pre><img src=pic.png alt=\"A pic\">\
<table><tr><th>H1<th align=right>H2<tr><td>1<td>2</table></body></html>");
    assert_eq!(d.title.as_deref(), Some("My & Page"));
    assert!(matches!(&d.blocks[0], Block::Heading { level: 2, .. }));
    let Block::Para { inlines, .. } = &d.blocks[1] else { panic!("{:?}", d.blocks) };
    assert!(inlines.iter().any(|i| matches!(i, Inline::Strong(_))));
    assert!(inlines.iter().any(|i| matches!(i, Inline::Link { href, .. } if href == "http://z")));
    assert!(inlines.contains(&Inline::Break));
    assert_eq!(d.blocks[2], Block::Rule);
    let Block::List { ordered: false, items, .. } = &d.blocks[3] else { panic!() };
    assert_eq!(items.len(), 2);
    assert!(matches!(&d.blocks[4], Block::List { ordered: true, start: 3, .. }));
    assert!(matches!(&d.blocks[5], Block::Quote(_)));
    assert!(matches!(&d.blocks[6], Block::Code { lang: Some(l), text, .. } if l == "py" && text == "print(1)"));
    assert_eq!(d.blocks[7], Block::Image { src: "pic.png".into(), alt: "A pic".into(), title: None });
    let Block::Table { head, rows, align, .. } = &d.blocks[8] else { panic!("{:?}", d.blocks) };
    assert_eq!(head.len(), 2);
    assert_eq!(rows.len(), 1);
    assert_eq!(align[1], Align::Right);
    assert!(!all_text(&d.blocks).contains("p{}"));
}

#[test]
fn html_script_and_friends_skipped() {
    let d = parse_html("<p>a</p><script>var x='<p>evil</p>';</script><style>.x{}</style><iframe src=x>f</iframe><object>o</object><!-- <p>hidden</p> --><input value=zz><textarea>ta</textarea><select><option>opt</option></select><button>btn</button><SCRIPT>x</SCRIPT ><p>b</p>");
    assert_eq!(all_text(&d.blocks), "a|b|");
}

#[test]
fn html_unterminated_script_drops_rest() {
    let d = parse_html("<p>a</p><script>alert(1)<p>b</p>");
    assert_eq!(all_text(&d.blocks), "a|");
}

#[test]
fn html_entities() {
    let d = parse_html("<p>&lt;x&gt; &amp;amp; &copy; &#65;&#x42; &eacute;&Eacute; &bogus; &nbsp;&unterminated 5 &lt 3</p>");
    let t = all_text(&d.blocks);
    assert!(t.starts_with("<x> &amp; © AB éÉ &bogus; \u{a0}&unterminated"), "{t}");
}

#[test]
fn html_malformed() {
    for s in [
        "<p>unclosed <b>bold <i>both",
        "<div><p>a</div></p></span></b>",
        "<ul><li>a<li>b<ul><li>c</ul>",
        "<table><td>x<tr><td>y",
        "<a href='x>never closed",
        "<p attr=\"unterminated>text",
        "<<<>>><!--",
        "</>< / p>",
        "<li>stray</li><td>cell</td>",
        "<h1>head<h2>another</h1>",
    ] {
        let _ = parse_html(s);
    }
    let d = parse_html("<p>unclosed <b>bold <i>both");
    assert_eq!(all_text(&d.blocks), "unclosed bold both|");
    let d = parse_html("<ul><li>a<li>b<ul><li>c</ul>");
    let Block::List { items, .. } = &d.blocks[0] else { panic!("{:?}", d.blocks) };
    assert_eq!(items.len(), 2);
    let d = parse_html("<li>x<li>y");
    assert!(matches!(&d.blocks[0], Block::List { items, .. } if items.len() == 2));
}

#[test]
fn depth_cap() {
    let s = "<blockquote>".repeat(10_000) + "deep";
    let d = parse_html(&s);
    fn depth(b: &[Block]) -> usize {
        b.iter()
            .map(|x| match x {
                Block::Quote(c) => 1 + depth(c),
                _ => 0,
            })
            .max()
            .unwrap_or(0)
    }
    assert!(depth(&d.blocks) <= 50);
    assert!(all_text(&d.blocks).contains("deep") || depth(&d.blocks) > 0);
    let md = ">".repeat(5_000) + " deep\n";
    let d = parse_markdown(&md);
    assert!(depth(&d.blocks) <= 50);
    let s = "<b>".repeat(10_000) + "x";
    let _ = parse_html(&s);
    let s = "- a\n".to_string() + &"  - a\n".repeat(0) + &(0..200).map(|i| format!("{}- n\n", "  ".repeat(i))).collect::<String>();
    let _ = parse_markdown(&s);
}

#[test]
fn truncation() {
    let big = "a".repeat(MAX_INPUT + 10);
    let d = parse_markdown(&big);
    assert!(d.truncated);
    let d = parse_html(&big);
    assert!(d.truncated);
    let mut s = "x".repeat(MAX_INPUT - 1);
    s.push('é'); // straddles the limit
    assert!(parse_markdown(&s).truncated);
    assert!(!parse_markdown("small").truncated);
}

#[test]
fn fuzz_random_bytes() {
    let mut x: u64 = 0x9E3779B97F4A7C15;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let alphabet: Vec<&str> = vec![
        "<", ">", "</", "/>", "=", "\"", "'", "&", ";", "#", "<p>", "<b>", "</b>", "<li>", "<td>", "<table>",
        "<script>", "</script>", "<!--", "-->", "|", "-", "*", "`", "```", "[", "](", ")", "\n", " ", "é", "x",
        "<pre>", "</pre>", "&#x", "&amp;", "> ", "1. ", "- [ ] ", "<a href=", "<img src=",
    ];
    for _ in 0..300 {
        let n = (next() % 200) as usize;
        let mut bytes = Vec::new();
        for _ in 0..n {
            if next() % 3 == 0 {
                bytes.push(next() as u8);
            } else {
                bytes.extend_from_slice(alphabet[(next() % alphabet.len() as u64) as usize].as_bytes());
            }
        }
        let s = String::from_utf8_lossy(&bytes).into_owned();
        let _ = parse_html(&s);
        let _ = parse_markdown(&s);
    }
}

fn tmp(name: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!("nibmd-{}-{}", name, std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn path_safety() {
    let root = tmp("path");
    let base = root.join("docs");
    fs::create_dir_all(base.join("img")).unwrap();
    fs::write(base.join("img/a b.png"), b"x").unwrap();
    fs::write(root.join("secret.txt"), b"s").unwrap();
    let local = |r: Option<Resolved>| match r {
        Some(Resolved::Local(p)) => Some(p),
        _ => None,
    };
    assert!(local(safe_local_path(&base, "img/a b.png")).is_some());
    assert!(local(safe_local_path(&base, "img/a%20b.png?x=1#f")).is_some());
    assert!(local(safe_local_path(&base, "./img/../img/a b.png")).is_some());
    assert!(safe_local_path(&base, "../secret.txt").is_none());
    assert!(safe_local_path(&base, "img/../../secret.txt").is_none());
    assert!(safe_local_path(&base, "%2e%2e/secret.txt").is_none());
    assert!(safe_local_path(&base, "missing.png").is_none());
    assert!(safe_local_path(&base, "javascript:alert(1)").is_none());
    assert!(safe_local_path(&base, "data:image/png;base64,AAAA").is_none());
    assert!(safe_local_path(&base, "\\\\server\\share\\x.png").is_none());
    assert!(safe_local_path(&base, "//server/share/x.png").is_none());
    assert!(safe_local_path(&base, "file://server/share/x.png").is_none());
    assert!(safe_local_path(&base, "img/a b.png:stream").is_none());
    assert!(safe_local_path(&base, "").is_none());
    assert_eq!(
        safe_local_path(&base, "https://e.com/x.png"),
        Some(Resolved::Remote("https://e.com/x.png".into()))
    );
    assert!(matches!(safe_local_path(&base, "HTTP://e.com"), Some(Resolved::Remote(_))));
    // absolute path / file URL inside vs outside
    let inside = base.join("img/a b.png").canonicalize().unwrap();
    let inside_s = inside.to_string_lossy().trim_start_matches(r"\\?\").replace('\\', "/");
    assert!(local(safe_local_path(&base, &inside_s)).is_some());
    let url = if inside_s.starts_with('/') { format!("file://{inside_s}") } else { format!("file:///{inside_s}") };
    assert!(local(safe_local_path(&base, &url.replace(' ', "%20"))).is_some());
    let out = root.join("secret.txt").canonicalize().unwrap();
    let out_s = out.to_string_lossy().trim_start_matches(r"\\?\").replace('\\', "/");
    assert!(safe_local_path(&base, &out_s).is_none());
    let url = if out_s.starts_with('/') { format!("file://{out_s}") } else { format!("file:///{out_s}") };
    assert!(safe_local_path(&base, &url).is_none());
    let _ = fs::remove_dir_all(&root);
}
