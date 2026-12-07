//! Syntax highlighting for the web view, computed on the server with the same `nib-hl` crate the desktop editor
//! uses, so both front ends colour code identically. Spans go to the browser as `[start, end, class]` triples in
//! UTF-16 code units of the line text (what JavaScript string offsets count); the class is `nib_hl::K::css`.
use std::path::Path;

use nib_hl::{detect, highlight_lines, Lang, Spans};
use serde_json::{json, Map, Value};

/// Lines longer than this are left plain (same cut-off as the old client-side tokenizer).
const LINE_MAX: usize = 2000;
/// Diffs larger than this are sent without highlighting.
const DIFF_MAX: usize = 4 * 1024 * 1024;

/// Language of a file name (path or bare name).
pub fn lang_of(name: &str) -> Lang { detect(Path::new(name)) }

fn utf16_len(s: &str) -> usize { s.chars().map(char::len_utf16).sum() }

/// One line's spans as JSON triples; byte ranges are converted to UTF-16 offsets and clamped to `line`.
pub fn line_json(line: &str, spans: &Spans) -> Value {
    if line.len() > LINE_MAX { return json!([]); }
    let mut out = vec![];
    let (mut byte, mut u16) = (0usize, 0usize);
    let mut to16 = |b: usize| -> usize {
        let b = b.min(line.len());
        if b < byte { byte = 0; u16 = 0; }
        u16 += utf16_len(&line[byte..b]);
        byte = b;
        u16
    };
    for (r, k) in spans {
        let Some(c) = k.css() else { continue };
        if r.start >= line.len() || !line.is_char_boundary(r.start) || !line.is_char_boundary(r.end.min(line.len())) { continue; }
        let (a, b) = (to16(r.start), to16(r.end));
        if b > a { out.push(json!([a, b, c])); }
    }
    Value::Array(out)
}

/// Highlight for the `lines` of a file page: `text` is the whole decoded file when available (so constructs that start
/// above the page are coloured right), else just the page; `first` is the 0-based index of `lines[0]` inside `text`.
pub fn page(name: &str, text: Option<&str>, first: usize, lines: &[String]) -> Value {
    let lang = lang_of(name);
    if lang == Lang::Plain || lines.is_empty() { return Value::Null; }
    let (all, base) = match text {
        Some(t) => (highlight_lines(lang, t), first),
        None => (highlight_lines(lang, &(lines.join("\n") + "\n")), 0),
    };
    Value::Array(lines.iter().enumerate().map(|(i, l)| all.get(base + i).map(|s| line_json(l, s)).unwrap_or_else(|| json!([]))).collect())
}

/// Path of the file a `diff --git` / `+++` / `---` header names (quotes and `a/` / `b/` prefixes removed).
fn header_path(s: &str) -> &str {
    let s = s.trim_end_matches('\r').trim_matches('"');
    s.strip_prefix("a/").or_else(|| s.strip_prefix("b/")).unwrap_or(s)
}

struct Side { idx: Vec<usize>, text: String }
impl Side {
    fn new() -> Self { Side { idx: vec![], text: String::new() } }
    fn push(&mut self, i: usize, content: &str) { self.idx.push(i); self.text.push_str(content); self.text.push('\n'); }
}

/// Highlight of a unified diff: `{ "<line index in unified.split('\n')>": [[start, end, class], ...] }`, offsets
/// relative to the line text after its `+` / `-` / ` ` marker. Each hunk side is parsed on its own (like the desktop).
pub fn diff(unified: &str) -> Value {
    let mut out = Map::new();
    if unified.len() > DIFF_MAX { return Value::Object(out); }
    let lines: Vec<&str> = unified.split('\n').collect();
    let mut lang = Lang::Plain;
    let (mut old, mut new) = (Side::new(), Side::new());
    let mut in_hunk = false;
    let flush = |old: &mut Side, new: &mut Side, lang: Lang, out: &mut Map<String, Value>| {
        if lang != Lang::Plain {
            // context lines sit on both sides; the new side is inserted last and wins, as on the desktop
            for side in [&*old, &*new] {
                if side.idx.is_empty() { continue; }
                for (k, spans) in highlight_lines(lang, &side.text).iter().enumerate() {
                    let Some(&i) = side.idx.get(k) else { break };
                    let v = line_json(&lines[i][1..], spans);
                    if v.as_array().is_some_and(|a| !a.is_empty()) { out.insert(i.to_string(), v); } else { out.remove(&i.to_string()); }
                }
            }
        }
        *old = Side::new();
        *new = Side::new();
    };
    for (i, raw) in lines.iter().enumerate() {
        if raw.starts_with("diff --git ") || raw.starts_with("diff --cc ") {
            flush(&mut old, &mut new, lang, &mut out);
            in_hunk = false;
            lang = raw.rsplit_once(" b/").map(|(_, b)| lang_of(header_path(b))).unwrap_or(Lang::Plain);
            continue;
        }
        if raw.starts_with("@@") {
            flush(&mut old, &mut new, lang, &mut out);
            in_hunk = true;
            continue;
        }
        if !in_hunk {
            if let Some(p) = raw.strip_prefix("+++ ") {
                if p.trim_end() != "/dev/null" { lang = lang_of(header_path(p)); }
            } else if let Some(p) = raw.strip_prefix("--- ") {
                if lang == Lang::Plain && p.trim_end() != "/dev/null" { lang = lang_of(header_path(p)); }
            }
            continue;
        }
        match raw.as_bytes().first() {
            Some(b'+') => new.push(i, &raw[1..]),
            Some(b'-') => old.push(i, &raw[1..]),
            Some(b' ') => { old.push(i, &raw[1..]); new.push(i, &raw[1..]); }
            Some(b'\\') => {}
            _ => { flush(&mut old, &mut new, lang, &mut out); in_hunk = false; }
        }
    }
    flush(&mut old, &mut new, lang, &mut out);
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn classes(v: &Value, line: usize, text: &str) -> Vec<(String, String)> {
        v[line.to_string()].as_array().map(|a| a.iter().map(|t| {
            let (s, e) = (t[0].as_u64().unwrap() as usize, t[1].as_u64().unwrap() as usize);
            let u: Vec<u16> = text.encode_utf16().collect();
            (String::from_utf16(&u[s..e]).unwrap(), t[2].as_str().unwrap().to_string())
        }).collect()).unwrap_or_default()
    }

    #[test]
    fn diff_sides_are_highlighted_per_line() {
        let u = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1,2 +1,2 @@\n // héllo\n-fn a() -> u32 { 1 }\n+fn a() -> u64 { \"é\".len() as u64 }\n";
        let v = diff(u);
        let l: Vec<&str> = u.split('\n').collect();
        assert!(classes(&v, 4, &l[4][1..]).contains(&("// héllo".into(), "c".into())));
        let del = classes(&v, 5, &l[5][1..]);
        assert!(del.contains(&("fn".into(), "k".into())) && del.contains(&("u32".into(), "ty".into())), "{del:?}");
        let add = classes(&v, 6, &l[6][1..]);
        assert!(add.contains(&("\"é\"".into(), "s".into())), "{add:?}");
        assert!(v.get("0").is_none() && v.get("3").is_none());
    }

    #[test]
    fn unknown_language_and_new_files() {
        assert!(diff("diff --git a/a.zzz b/a.zzz\n@@ -1 +1 @@\n-x\n+y\n").as_object().unwrap().is_empty());
        let u = "diff --git a/n.py b/n.py\nnew file mode 100644\n--- /dev/null\n+++ b/n.py\n@@ -0,0 +1 @@\n+def f(): pass\n";
        assert!(classes(&diff(u), 5, "def f(): pass").contains(&("def".into(), "k".into())));
    }

    #[test]
    fn page_uses_whole_file_context() {
        let text = "/* start\nstill comment */\nfn x() {}\n";
        let lines = vec!["still comment */".to_string(), "fn x() {}".to_string()];
        let v = page("a.rs", Some(text), 1, &lines);
        assert_eq!(v[0][0][2], "c");
        assert_eq!(v[1][0][2], "k");
        assert!(page("a.unknownext", Some(text), 0, &lines).is_null());
    }
}
