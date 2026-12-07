//! Desktop syntax highlighting: the incremental, viewport-only tree-sitter state of one tab. Languages, grammars,
//! token classes and line lexers live in the shared `nib-hl` crate (the web view uses the same one).
use std::{path::Path, sync::Arc, time::Instant};

use gpui_kit::Hsla;
pub use nib_hl::*;
use nib_hl::tree_sitter::{InputEdit, Parser, Tree};

use crate::buf::Snap;
use crate::doc::Doc;
use crate::theme::Palette;

/// Desktop colours of a token class (VS Code Dark/Light Modern, from `Palette`).
pub trait KColor { fn color(self, p: &Palette) -> Option<Hsla>; }

impl KColor for K {
    fn color(self, p: &Palette) -> Option<Hsla> {
        Some(match self {
            K::None | K::Skip => return None,
            K::Keyword => p.keyword, K::Control => p.control, K::String => p.string, K::Number => p.number,
            K::Comment => p.comment, K::Function => p.function, K::Type => p.type_, K::Variable => p.variable,
            K::Constant => p.constant, K::Escape => p.escape, K::Regex => p.regex, K::Selector => p.selector, K::Error => p.error, K::Warn => p.warn, K::Info => p.info,
            K::Dim => p.fg_dim,
            K::Col(n) => [p.variable, p.string, p.number, p.function, p.type_, p.control, p.constant, p.keyword][n as usize % 8],
        })
    }
}

struct TsState { t: Ts, c: Arc<Compiled>, parser: Parser, tree: Tree }

enum Src { None, Map(Arc<Doc>), Text(Vec<u8>) }
impl Src {
    fn bytes(&self) -> &[u8] { match self { Src::None => &[], Src::Map(d) => d.bytes(), Src::Text(v) => v } }
}

/// Per-tab highlighter state.
pub struct Hl {
    lang: Lang,
    big: bool,
    ts: Option<TsState>,
    src: Src,
    ver: Option<u64>,
    cache: Option<((u64, usize, usize), Vec<Spans>)>,
    csv_sep: u8,
    log: bool,
    /// Language chosen by the user for this tab (None = auto-detect from the file name).
    forced: Option<Lang>,
}

impl Hl {
    pub fn new(path: &Path) -> Hl {
        Hl { lang: detect(path), big: false, ts: None, src: Src::None, ver: None, cache: None, csv_sep: 0, log: std::env::var_os("NIB_HL_LOG").is_some(), forced: None }
    }

    /// Status-bar text: the auto-detected name, or "<name> (forced)" after a manual choice.
    pub fn label(&self) -> String {
        if self.forced.is_some() { return format!("{} (forced)", lang_name(self.lang)); }
        match self.lang {
            Lang::Ts(t) => t.label(),
            Lang::Log => "Log", Lang::Csv(b'\t') => "TSV", Lang::Csv(_) => "CSV", Lang::Generic(_) => "Code", Lang::Plain => "Plain Text",
        }.to_string()
    }

    pub fn forced(&self) -> Option<Lang> { self.forced }

    /// Force `l` (None = back to auto-detect for `path`) and drop all parse state so the next frame re-highlights.
    pub fn set_forced(&mut self, l: Option<Lang>, path: &Path) {
        self.forced = l;
        self.lang = l.unwrap_or_else(|| detect(path));
        self.big = false; self.ts = None; self.src = Src::None; self.ver = None; self.cache = None; self.csv_sep = 0;
    }

    /// The file was renamed: re-detect unless the language is forced.
    pub fn renamed(&mut self, path: &Path) { if self.forced.is_none() { self.set_forced(None, path); } }

    /// Bring the parse tree up to date with the document (`ver` changes whenever the text does).
    pub fn sync(&mut self, snap: &Snap, ver: u64) {
        if self.ver == Some(ver) { return; }
        self.ver = Some(ver);
        self.cache = None;
        let t0 = Instant::now();
        let len = match snap { Snap::Map(d) => d.bytes().len(), Snap::Rope(r) => r.len_bytes() };
        if let Lang::Csv(_) = self.lang { if self.csv_sep == 0 { self.csv_sep = sniff_sep(snap, self.lang); } }
        let Lang::Ts(t) = self.lang else { return };
        self.big = len > TS_LIMIT;
        if self.big { self.ts = None; self.src = Src::None; return; }
        let new = match snap {
            Snap::Map(d) => Src::Map(d.clone()),
            Snap::Rope(r) => { let mut v = Vec::with_capacity(len); for c in r.chunks() { v.extend_from_slice(c.as_bytes()); } Src::Text(v) }
        };
        let nb = new.bytes();
        let mut done = false;
        if let Some(ts) = self.ts.as_mut() {
            let ob = self.src.bytes();
            let p = common_prefix(ob, nb);
            let s = common_suffix(ob, nb, ob.len().min(nb.len()) - p);
            if p != ob.len() || p != nb.len() {
                let (oe, ne) = (ob.len() - s, nb.len() - s);
                ts.tree.edit(&InputEdit { start_byte: p, old_end_byte: oe, new_end_byte: ne, start_position: point_at(nb, p), old_end_position: point_at(ob, oe), new_end_position: point_at(nb, ne) });
                if let Some(tr) = ts.parser.parse(nb, Some(&ts.tree)) { ts.tree = tr; } else { self.ts = None; }
            }
            done = self.ts.is_some();
        }
        if !done {
            self.ts = (|| {
                let c = compiled(t)?;
                let mut parser = Parser::new();
                parser.set_language(&c.lang).ok()?;
                let tree = parser.parse(nb, None)?;
                Some(TsState { t, c, parser, tree })
            })();
        }
        self.src = new;
        if self.log { eprintln!("hl parse {:?} {} bytes: {:?}", self.lang, len, t0.elapsed()); }
    }

    /// Highlight spans (byte ranges inside each row's text) for the visible rows `(line start offset, text)`.
    pub fn spans(&mut self, rows: &[(usize, String)]) -> Vec<Spans> {
        let t0 = Instant::now();
        let out = self.spans_inner(rows);
        if self.log { eprintln!("hl viewport {} lines: {:?}", rows.len(), t0.elapsed()); }
        out
    }

    fn spans_inner(&mut self, rows: &[(usize, String)]) -> Vec<Spans> {
        if rows.is_empty() { return vec![]; }
        match self.lang {
            Lang::Plain => rows.iter().map(|_| vec![]).collect(),
            Lang::Log => rows.iter().map(|r| lex_log(&r.1)).collect(),
            Lang::Csv(_) => { let s = if self.csv_sep == 0 { b',' } else { self.csv_sep }; rows.iter().map(|r| lex_csv(&r.1, s)).collect() }
            Lang::Generic(cm) => rows.iter().map(|r| lex_generic(&r.1, cm)).collect(),
            Lang::Ts(t) => {
                if self.ts.is_none() || self.big { return rows.iter().map(|r| lex_generic(&r.1, t.comment())).collect(); }
                let key = (self.ver.unwrap_or(0), rows[0].0, rows.len());
                if let Some((k, v)) = &self.cache { if *k == key { return v.clone(); } }
                let v = self.ts_spans(rows);
                self.cache = Some((key, v.clone()));
                v
            }
        }
    }

    fn ts_spans(&self, rows: &[(usize, String)]) -> Vec<Spans> {
        let ts = self.ts.as_ref().unwrap();
        ts_line_spans(&ts.c, ts.t, &ts.tree, self.src.bytes(), rows)
    }
}

fn sniff_sep(snap: &Snap, lang: Lang) -> u8 {
    let Lang::Csv(def) = lang else { return b',' };
    sniff_csv_sep(&snap.lines(0..1).pop().map(|x| x.1).unwrap_or_default(), def)
}

#[cfg(test)]
mod tests {
    use super::*;

    use ropey::Rope;
    #[test]
    fn language_list_complete_and_unique() {
        let v = languages();
        assert_eq!(v[0], ("Plain Text", Lang::Plain));
        let mut names: Vec<_> = v.iter().map(|x| x.0).collect();
        names.sort(); names.dedup();
        assert_eq!(names.len(), v.len(), "labels unique");
        for l in ["Rust", "Python", "TOML", "Dockerfile", "INI", "C#", "C++", "Log", "CSV", "TSV"] { assert!(v.iter().any(|x| x.0 == l), "{l}"); }
        assert_eq!(v.iter().filter(|x| matches!(x.1, Lang::Ts(_))).count(), 25);
        assert_eq!(lang_name(Lang::Ts(Ts::Rust)), "Rust");
    }
    #[test]
    fn force_and_reset() {
        let mut h = Hl::new(Path::new("Makefile.unknown"));
        assert_eq!(h.label(), "Plain Text");
        h.set_forced(Some(Lang::Ts(Ts::Python)), Path::new("Makefile.unknown"));
        assert_eq!(h.label(), "Python (forced)");
        h.renamed(Path::new("x.rs"));
        assert_eq!(h.label(), "Python (forced)");
        h.set_forced(None, Path::new("x.rs"));
        assert_eq!(h.label(), "Rust");
        h.renamed(Path::new("x.py"));
        assert_eq!(h.label(), "Python");
    }
    #[test]
    fn forced_highlights_extensionless() {
        let mut h = Hl::new(Path::new("script"));
        let snap = Snap::Rope(Rope::from_str("def f(x):
    return 1
"));
        h.sync(&snap, 1);
        let rows = vec![(0usize, "def f(x):".to_string())];
        assert!(h.spans(&rows)[0].is_empty());
        h.set_forced(Some(Lang::Ts(Ts::Python)), Path::new("script"));
        h.sync(&snap, 1);
        assert!(!h.spans(&rows)[0].is_empty());
    }
    #[test]
    fn rust_incremental_timing() {
        let unit = "pub fn func_1(x: u32, y: &str) -> Result<Vec<u8>, String> {
    let v = x.wrapping_mul(3) as usize; // comment
    if y.len() > v { return Err(format!(\"bad {}\", y)); }
    Ok(vec![0u8; v])
}

";
        let mut text = String::new();
        while text.len() < 1_000_000 { text.push_str(unit); }
        let mut hl = Hl::new(Path::new("x.rs"));
        let mut rope = Rope::from_str(&text);
        let t = Instant::now(); hl.sync(&Snap::Rope(rope.clone()), 1); println!("first parse (incl. query compile) {} bytes: {:?}", text.len(), t.elapsed());
        let mid = rope.len_chars() / 2;
        let line = rope.char_to_line(mid); let start = rope.line_to_char(line);
        let rows: Vec<(usize, String)> = (line..line + 60).map(|i| (rope.line_to_byte(i), rope.line(i).to_string().trim_end().to_string())).collect();
        let t = Instant::now(); let sp = hl.spans(&rows); println!("viewport 60 lines: {:?} ({} spans)", t.elapsed(), sp.iter().map(|x| x.len()).sum::<usize>());
        rope.insert(start, " ");
        let t = Instant::now(); hl.sync(&Snap::Rope(rope.clone()), 2); println!("incremental reparse after 1-char edit: {:?}", t.elapsed());
        let rows: Vec<(usize, String)> = (line..line + 60).map(|i| (rope.line_to_byte(i), rope.line(i).to_string().trim_end().to_string())).collect();
        let t = Instant::now(); let sp = hl.spans(&rows); println!("viewport after edit: {:?} ({} spans)", t.elapsed(), sp.iter().map(|x| x.len()).sum::<usize>());
        assert!(!sp[0].is_empty());
    }
    fn spans_of(file: &str, code: &str) -> Vec<(String, K)> {
        let mut h = Hl::new(Path::new(file));
        h.sync(&Snap::Rope(Rope::from_str(code)), 1);
        let mut off = 0;
        let rows: Vec<(usize, String)> = code.lines().map(|l| { let r = (off, l.to_string()); off += l.len() + 1; r }).collect();
        let sp = h.spans(&rows);
        rows.iter().zip(sp).flat_map(|(r, s)| s.into_iter().map(|(rg, k)| (r.1[rg].to_string(), k)).collect::<Vec<_>>()).collect()
    }
    fn kind_for(v: &[(String, K)], w: &str) -> Option<K> { v.iter().find(|x| x.0 == w).map(|x| x.1) }
    #[test]
    fn kind_of_names() {
        assert_eq!(kind_of("variable"), K::Variable);
        assert_eq!(kind_of("variable.parameter"), K::Variable);
        assert_eq!(kind_of("variable.builtin"), K::Keyword);
        assert_eq!(kind_of("property"), K::Variable);
        assert_eq!(kind_of("function.call"), K::Function);
        assert_eq!(kind_of("function.method"), K::Function);
        assert_eq!(kind_of("constant"), K::Constant);
        assert_eq!(kind_of("constant.builtin"), K::Keyword);
        assert_eq!(kind_of("keyword.control.import"), K::Control);
        assert_eq!(kind_of("keyword"), K::Keyword);
        assert_eq!(kind_of("storage.type"), K::Keyword);
        assert_eq!(kind_of("constructor"), K::Type);
        assert_eq!(kind_of("type.builtin"), K::Type);
        assert_eq!(kind_of("tag"), K::Keyword);
        assert_eq!(kind_of("tag.attribute"), K::Variable);
        assert_eq!(kind_of("string.special"), K::String);
        assert_eq!(kind_of("string.regexp"), K::Regex);
        assert_eq!(kind_of("string.special.key"), K::Variable);
        assert_eq!(kind_of("operator"), K::Skip);
        assert_eq!(kind_of("punctuation.bracket"), K::Skip);
    }
    #[test]
    fn js_semantic_colours() {
        let code = "import { x } from './a';
const MAX = 10;
function run(items) {
  const re = /ab+c/g;
  if (this.ok) { return items.map(foo); }
  console.log(MAX, null);
}
class Foo extends Bar {}
";
        let v = spans_of("a.js", code);
        assert_eq!(kind_for(&v, "import"), Some(K::Control));
        assert_eq!(kind_for(&v, "return"), Some(K::Control));
        assert_eq!(kind_for(&v, "if"), Some(K::Control));
        assert_eq!(kind_for(&v, "const"), Some(K::Keyword));
        assert_eq!(kind_for(&v, "class"), Some(K::Keyword));
        assert_eq!(kind_for(&v, "this"), Some(K::Keyword));
        assert_eq!(kind_for(&v, "null"), Some(K::Keyword));
        assert_eq!(kind_for(&v, "MAX"), Some(K::Constant));
        assert_eq!(kind_for(&v, "items"), Some(K::Variable));
        assert_eq!(kind_for(&v, "x"), Some(K::Variable));
        assert_eq!(kind_for(&v, "run"), Some(K::Function));
        assert_eq!(kind_for(&v, "map"), Some(K::Function));
        assert_eq!(kind_for(&v, "ok"), Some(K::Variable));
        assert_eq!(kind_for(&v, "Foo"), Some(K::Type));
        assert_eq!(kind_for(&v, "/ab+c/g"), Some(K::Regex));
        assert_eq!(kind_for(&v, "10"), Some(K::Number));
        // coverage: most identifier/keyword/literal bytes are coloured, not default
        let (mut word, mut col) = (0usize, 0usize);
        for (i, l) in code.lines().enumerate() {
            let _ = i;
            for w in l.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| !w.is_empty()) { word += w.len(); }
        }
        for (t, _) in &v { col += t.chars().filter(|c| c.is_alphanumeric() || *c == '_').count(); }
        assert!(col * 100 > word * 60, "coloured {col} of {word}");
    }
    #[test]
    fn ts_css_json_colours() {
        let v = spans_of("a.ts", "export const a: string = b as number;
interface P { id: number }
");
        assert_eq!(kind_for(&v, "export"), Some(K::Control));
        assert_eq!(kind_for(&v, "as"), Some(K::Control));
        assert_eq!(kind_for(&v, "string"), Some(K::Keyword));
        assert_eq!(kind_for(&v, "P"), Some(K::Type));
        let v = spans_of("a.css", ".box > a#id { color: red; margin: 10px; --x: 1; }
");
        assert_eq!(kind_for(&v, "box"), Some(K::Selector));
        assert_eq!(kind_for(&v, "id"), Some(K::Selector));
        assert_eq!(kind_for(&v, "color"), Some(K::Variable));
        assert_eq!(kind_for(&v, "red"), Some(K::String));
        assert_eq!(kind_for(&v, "10px"), Some(K::Number));
        let v = spans_of("a.json", "{\"name\": \"nib\", \"n\": 1, \"t\": true}
");
        assert_eq!(kind_for(&v, "\"name\""), Some(K::Variable));
        assert_eq!(kind_for(&v, "\"nib\""), Some(K::String));
        assert_eq!(kind_for(&v, "true"), Some(K::Keyword));
    }
}
