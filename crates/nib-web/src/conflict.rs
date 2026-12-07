//! GET /api/conflict: one conflicted file as ours / base / theirs blocks between the cleanly merged lines, with syntax
//! spans, for the web conflict view. Same source and parser as the desktop merge view (`merge3`); writing the result
//! is `edit::resolve` (POST /api/resolve).
use crate::api::{git_run, git_top, ok, root_by_id};
use crate::http::Request;
use crate::merge3::{self, disp, Seg};
use crate::sec::{self, ApiErr, Root};
use crate::server::State;
use crate::synhl;
use serde_json::{json, Value};

/// Largest merged text that is sent (and resolved) on the web.
pub const CONFLICT_MAX: usize = 4 * 1024 * 1024;
/// Highlighting is skipped above this size.
const HL_MAX: usize = 1024 * 1024;

pub(crate) struct Loaded {
    pub segs: Vec<Seg>,
    pub crlf: bool,
    /// Object ids of stages 2 / 1 / 3 ("ours base theirs"): a write is refused when the index moved on.
    pub stages: String,
}

/// Root-relative, validated path (blocklist respects --allow-secrets-files for reading).
pub(crate) fn rel_of(st: &State, path: &str) -> Result<String, ApiErr> {
    let comps = sec::rel_components(path)?;
    if comps.is_empty() {
        return Err(ApiErr::new(400, "missing path"));
    }
    let rel = comps.join("/");
    if sec::blocked_rel(&rel, st.allow_secrets) {
        return Err(ApiErr::new(403, "path is hidden by the secrets policy"));
    }
    Ok(rel)
}

fn oid(st: &State, root: &Root, spec: &str) -> Result<Option<String>, ApiErr> {
    let o = git_run(st, root, &["rev-parse", "--verify", "-q", spec], 4096)?;
    Ok(if o.code == 0 { Some(String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|s| !s.is_empty()) } else { None })
}

/// Read ours / base / theirs from the index (stages 2 / 1 / 3) of `rel` and parse the diff3 merge.
pub(crate) fn load(st: &State, root: &Root, prefix: &str, rel: &str) -> Result<Loaded, ApiErr> {
    let full = format!("{prefix}{rel}");
    let ours = oid(st, root, &format!(":2:{full}"))?.ok_or_else(|| ApiErr::new(422, "no 'ours' version (deleted on one side): resolve it with git"))?;
    let theirs = oid(st, root, &format!(":3:{full}"))?.ok_or_else(|| ApiErr::new(422, "no 'theirs' version (deleted on one side): resolve it with git"))?;
    let base = oid(st, root, &format!(":1:{full}"))?.unwrap_or_else(|| merge3::EMPTY_BLOB.to_string());
    // size check before merging (a huge blob would tie up git and memory until the timeout)
    for id in [&ours, &base, &theirs] {
        let o = git_run(st, root, &["cat-file", "-s", id.as_str()], 64)?;
        let n: u64 = String::from_utf8_lossy(&o.stdout).trim().parse().unwrap_or(u64::MAX);
        if o.code != 0 || n > CONFLICT_MAX as u64 {
            return Err(ApiErr::new(413, "file too large for the web conflict view: use the desktop app or git"));
        }
    }
    let args = merge3::merge_file_args(&ours, &base, &theirs);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let o = git_run(st, root, &args, CONFLICT_MAX + 1)?;
    if !(0..128).contains(&o.code) {
        let binary = o.stderr.to_ascii_lowercase().contains("binary");
        return Err(ApiErr::new(422, if binary { "binary file: resolve it with git (git checkout --ours / --theirs)" } else { "git merge-file failed" }));
    }
    if o.truncated || o.stdout.len() > CONFLICT_MAX {
        return Err(ApiErr::new(413, "file too large for the web conflict view: use the desktop app or git"));
    }
    let text = String::from_utf8(o.stdout).map_err(|_| ApiErr::new(422, "the file is not valid UTF-8 text: resolve it with git or the desktop app"))?;
    Ok(Loaded { crlf: text.contains("\r\n"), segs: merge3::parse(&text), stages: format!("{ours} {base} {theirs}") })
}

/// Spans per line for the three versions of the file (common lines + one side), so constructs that span a conflict are
/// coloured as in the real file. Returns per segment: common -> [spans...], conflict -> {ours, base, theirs}.
fn highlight(name: &str, segs: &[Seg]) -> Value {
    let lang = synhl::lang_of(name);
    if lang == nib_hl::Lang::Plain {
        return Value::Null;
    }
    let side = |pick: &dyn Fn(&merge3::Conflict) -> &Vec<String>| -> Vec<Vec<Value>> {
        let mut text = String::new();
        let mut lines: Vec<(usize, String)> = vec![]; // (segment, display text)
        for (i, s) in segs.iter().enumerate() {
            let ls: &Vec<String> = match s {
                Seg::Common(ls) => ls,
                Seg::Conflict(c) => pick(c),
            };
            for l in ls {
                let d = disp(l);
                text.push_str(&d);
                text.push('\n');
                lines.push((i, d));
            }
        }
        let spans = nib_hl::highlight_lines(lang, &text);
        let mut out: Vec<Vec<Value>> = vec![vec![]; segs.len()];
        for (k, (i, d)) in lines.iter().enumerate() {
            out[*i].push(spans.get(k).map(|s| synhl::line_json(d, s)).unwrap_or_else(|| json!([])));
        }
        out
    };
    let o = side(&|c| &c.ours);
    let b = side(&|c| &c.base);
    let t = side(&|c| &c.theirs);
    Value::Array(
        segs.iter()
            .enumerate()
            .map(|(i, s)| match s {
                Seg::Common(_) => Value::Array(o[i].clone()),
                Seg::Conflict(_) => json!({ "ours": o[i], "base": b[i], "theirs": t[i] }),
            })
            .collect(),
    )
}

pub fn get(st: &State, req: &Request) -> Result<crate::http::Response, ApiErr> {
    let (idx, root) = root_by_id(st, req.q("root"))?;
    let rel = rel_of(st, req.q("path").unwrap_or(""))?;
    let (_, prefix) = git_top(st, idx, root)?;
    let l = load(st, root, &prefix, &rel)?;
    let size: usize = l.segs.iter().map(|s| match s {
        Seg::Common(ls) => ls.iter().map(String::len).sum::<usize>(),
        Seg::Conflict(c) => c.ours.iter().chain(&c.base).chain(&c.theirs).map(String::len).sum(),
    }).sum();
    let lines = |ls: &Vec<String>| ls.iter().map(|l| disp(l)).collect::<Vec<_>>();
    let segs: Vec<Value> = l
        .segs
        .iter()
        .map(|s| match s {
            Seg::Common(ls) => json!({ "c": lines(ls) }),
            Seg::Conflict(c) => json!({ "ours": lines(&c.ours), "base": lines(&c.base), "theirs": lines(&c.theirs) }),
        })
        .collect();
    let (count, _) = merge3::counts(&l.segs);
    let hl = if size <= HL_MAX { highlight(&rel, &l.segs) } else { Value::Null };
    let file_hash = crate::edit::file_hash(root, &rel).unwrap_or_default();
    ok(json!({ "path": rel, "segs": segs, "hl": hl, "count": count, "crlf": l.crlf, "stages": l.stages, "fileHash": file_hash }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_follow_segments() {
        let m = "<".repeat(merge3::MARK);
        let text = format!("fn a() {{\n{m} ours\n    let x = 1;\n{} base\n    let x = 0;\n{}\n    let x = \"two\";\n{} theirs\n}}\n", "|".repeat(merge3::MARK), "=".repeat(merge3::MARK), ">".repeat(merge3::MARK));
        let segs = merge3::parse(&text);
        let v = highlight("a.rs", &segs);
        let a = v.as_array().unwrap();
        assert_eq!(a.len(), 3);
        assert_eq!(a[0].as_array().unwrap().len(), 1, "one common line before");
        let t = &a[1]["theirs"][0];
        assert!(t.to_string().contains("\"s\""), "string token in theirs: {t}");
        assert!(highlight("a.unknownext", &segs).is_null());
    }
}
