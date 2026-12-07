//! Syntax highlighting shared by the Nib desktop editor and its web view: language detection, tree-sitter
//! (arborium) grammars and queries mapped to VS Code token classes, and hand-written line lexers for logs, CSV and
//! files above `TS_LIMIT`. Both front ends colour code only through this crate, so they always agree.
use std::{collections::HashMap, ops::Range, path::Path, sync::{Arc, Mutex, OnceLock}};

pub use arborium::tree_sitter;
use arborium::tree_sitter::{Language, Parser, Point, Query, QueryCursor, StreamingIterator, Tree};

pub const TS_LIMIT: usize = 1 << 20;

/// Token class; the desktop maps it to `Palette` colours, the web view to `t-<class>` CSS classes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum K { None, Skip, Keyword, Control, String, Number, Comment, Function, Type, Variable, Constant, Escape, Regex, Selector, Error, Warn, Info, Dim, Col(u8) }

impl K {
    /// Short CSS class suffix used by the web view (`t-<css>`); None = default foreground.
    pub fn css(self) -> Option<&'static str> {
        Some(match self {
            K::None | K::Skip => return None,
            K::Keyword => "k", K::Control => "ctl", K::String => "s", K::Number => "n", K::Comment => "c", K::Function => "f",
            K::Type => "ty", K::Variable => "v", K::Constant => "cn", K::Escape => "e", K::Regex => "re", K::Selector => "sel",
            K::Error => "err", K::Warn => "warn", K::Info => "info", K::Dim => "dim",
            K::Col(n) => ["v", "s", "n", "f", "ty", "ctl", "cn", "k"][n as usize % 8],
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Ts { Rust, Js, TypeScript, Tsx, Json, Python, Go, C, Cpp, CSharp, Java, Html, Css, Bash, PowerShell, Sql, Php, Ruby, Lua, Yaml, Toml, Markdown, Dockerfile, Xml, Ini }

/// Comment style used by the generic lexer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cm { Slash, Hash, Dash, Sql, Semi, Md, None }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang { Ts(Ts), Log, Csv(u8), Generic(Cm), Plain }

impl Ts {
    pub fn comment(self) -> Cm {
        use Ts::*;
        match self {
            Rust | Js | TypeScript | Tsx | Json | Go | C | Cpp | CSharp | Java | Css | Php => Cm::Slash,
            Python | Bash | PowerShell | Ruby | Yaml | Toml | Dockerfile => Cm::Hash,
            Lua => Cm::Dash,
            Sql => Cm::Sql,
            Ini => Cm::Semi,
            Markdown => Cm::Md,
            Html | Xml => Cm::None,
        }
    }
    pub fn label(self) -> &'static str {
        use Ts::*;
        match self {
            Rust => "Rust", Js => "JavaScript", TypeScript => "TypeScript", Tsx => "TSX", Json => "JSON", Python => "Python", Go => "Go",
            C => "C", Cpp => "C++", CSharp => "C#", Java => "Java", Html => "HTML", Css => "CSS", Bash => "Shell", PowerShell => "PowerShell",
            Sql => "SQL", Php => "PHP", Ruby => "Ruby", Lua => "Lua", Yaml => "YAML", Toml => "TOML", Markdown => "Markdown",
            Dockerfile => "Dockerfile", Xml => "XML", Ini => "INI",
        }
    }
}

/// Every language a user can force on a tab: (label shown in the picker, language). Plain text first, then A-Z.
pub fn languages() -> Vec<(&'static str, Lang)> {
    use Ts::*;
    let mut v: Vec<(&'static str, Lang)> = [Rust, Js, TypeScript, Tsx, Json, Python, Go, C, Cpp, CSharp, Java, Html, Css, Bash, PowerShell, Sql, Php, Ruby, Lua, Yaml, Toml, Markdown, Dockerfile, Xml, Ini]
        .into_iter().map(|t| (t.label(), Lang::Ts(t))).collect();
    v.extend([("Log", Lang::Log), ("CSV", Lang::Csv(b',')), ("TSV", Lang::Csv(b'\t')),
        ("Code (// comments)", Lang::Generic(Cm::Slash)), ("Code (# comments)", Lang::Generic(Cm::Hash)), ("Code (-- comments)", Lang::Generic(Cm::Dash)),
        ("Code (; comments)", Lang::Generic(Cm::Semi)), ("Code (no comments)", Lang::Generic(Cm::None))]);
    v.sort_by_key(|(n, _)| n.to_lowercase());
    v.insert(0, ("Plain Text", Lang::Plain));
    v
}

/// Picker label of a forced language.
pub fn lang_name(l: Lang) -> &'static str { languages().into_iter().find(|(_, x)| *x == l).map(|x| x.0).unwrap_or("Plain Text") }

pub fn detect(path: &Path) -> Lang {
    let name = path.file_name().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    let ext = name.rsplit_once('.').map(|x| x.1).unwrap_or("");
    if name == "dockerfile" || name == "containerfile" || name.starts_with("dockerfile.") || ext == "dockerfile" { return Lang::Ts(Ts::Dockerfile); }
    if (name.starts_with("docker-compose") || name.starts_with("compose.")) && (ext == "yml" || ext == "yaml") { return Lang::Ts(Ts::Yaml); }
    match name.as_str() {
        "makefile" | "gnumakefile" | "cmakelists.txt" | ".gitignore" | ".dockerignore" | ".gitattributes" | "justfile" => return Lang::Generic(Cm::Hash),
        "gemfile" | "rakefile" | "vagrantfile" => return Lang::Ts(Ts::Ruby),
        ".bashrc" | ".zshrc" | ".profile" | ".bash_profile" => return Lang::Ts(Ts::Bash),
        ".editorconfig" | ".gitconfig" => return Lang::Ts(Ts::Ini),
        _ => {}
    }
    if name.starts_with(".env") { return Lang::Generic(Cm::Hash); }
    if name.contains(".log.") { return Lang::Log; }
    use Ts::*;
    let t = |x| Lang::Ts(x);
    match ext {
        "rs" => t(Rust), "js" | "mjs" | "cjs" | "jsx" => t(Js), "ts" | "mts" | "cts" => t(TypeScript), "tsx" => t(Tsx),
        "json" | "jsonc" | "json5" | "webmanifest" | "geojson" => t(Json), "py" | "pyw" | "pyi" => t(Python), "go" => t(Go),
        "c" | "h" => t(C), "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" | "inl" | "ino" => t(Cpp), "cs" | "csx" => t(CSharp), "java" => t(Java),
        "html" | "htm" | "xhtml" | "vue" => t(Html), "css" => t(Css),
        "sh" | "bash" | "zsh" | "ksh" => t(Bash), "ps1" | "psm1" | "psd1" => t(PowerShell), "sql" => t(Sql),
        "php" | "phtml" => t(Php), "rb" | "rake" | "gemspec" | "ru" => t(Ruby), "lua" => t(Lua),
        "yml" | "yaml" => t(Yaml), "toml" | "lock" => t(Toml), "md" | "markdown" | "mdx" => t(Markdown),
        "xml" | "xsd" | "xsl" | "xslt" | "svg" | "csproj" | "vcxproj" | "xaml" | "plist" | "props" | "targets" | "resx" | "wsdl" | "rss" | "atom" | "config" => t(Xml),
        "ini" | "cfg" | "conf" | "properties" | "desktop" => t(Ini),
        "log" => Lang::Log, "csv" => Lang::Csv(b','), "tsv" | "tab" => Lang::Csv(b'\t'),
        "kt" | "kts" | "swift" | "dart" | "scala" | "groovy" | "gradle" | "zig" | "rsx" | "proto" | "scss" | "less" | "glsl" | "hlsl" | "v" | "sol" => Lang::Generic(Cm::Slash),
        "pl" | "pm" | "r" | "jl" | "nim" | "tf" | "cmake" | "mk" | "ex" | "exs" | "cr" => Lang::Generic(Cm::Hash),
        "hs" | "elm" | "ada" | "vhd" => Lang::Generic(Cm::Dash),
        "bat" | "cmd" => Lang::Generic(Cm::None),
        _ => Lang::Plain,
    }
}

// ---------------------------------------------------------------- tree-sitter backend

#[doc(hidden)]
pub struct Compiled { pub lang: Language, pub query: Query, pub kinds: Vec<K> }

fn ts_grammar(t: Ts) -> Option<(Language, String)> {
    let (l, mut q) = ts_grammar_raw(t)?;
    match t {
        // JSON keys: the generic `(string) @string` pattern comes later and would repaint them
        Ts::Json => q.push_str("\n(pair key: (string) @string.special.key)\n"),
        Ts::Css => q.insert_str(0, "(plain_value) @string\n"),
        _ => {}
    }
    Some((l, q))
}

fn ts_grammar_raw(t: Ts) -> Option<(Language, String)> {
    macro_rules! l { ($m:ident) => { Some((arborium::$m::language().into(), arborium::$m::HIGHLIGHTS_QUERY.to_string())) } }
    match t {
        Ts::Rust => l!(lang_rust), Ts::Js => l!(lang_javascript), Ts::TypeScript => l!(lang_typescript), Ts::Tsx => l!(lang_tsx),
        Ts::Json => l!(lang_json), Ts::Python => l!(lang_python), Ts::Go => l!(lang_go), Ts::C => l!(lang_c),
        Ts::Java => l!(lang_java), Ts::Html => l!(lang_html), Ts::Css => l!(lang_css),
        Ts::Bash => l!(lang_bash), Ts::PowerShell => l!(lang_powershell), Ts::Php => l!(lang_php),
        Ts::Ruby => l!(lang_ruby), Ts::Lua => l!(lang_lua), Ts::Yaml => l!(lang_yaml), Ts::Toml => l!(lang_toml),
        Ts::Markdown => l!(lang_markdown), Ts::Dockerfile => l!(lang_dockerfile), Ts::Xml => l!(lang_xml), Ts::Ini => l!(lang_ini),
        #[cfg(feature = "grammar-sql")] Ts::Sql => l!(lang_sql),
        #[cfg(feature = "grammar-cpp")] Ts::Cpp => l!(lang_cpp),
        #[cfg(feature = "grammar-csharp")] Ts::CSharp => l!(lang_c_sharp),
        #[allow(unreachable_patterns)] _ => None,
    }
}

#[doc(hidden)]
pub fn kind_of(n: &str) -> K {
    if n.starts_with('_') || n.starts_with("local") || n.starts_with("injection") || matches!(n, "spell" | "nospell" | "none" | "embedded" | "conceal") { return K::Skip; }
    let (b, rest) = n.split_once('.').unwrap_or((n, ""));
    let has = |ws: &[&str]| ws.iter().any(|w| rest.contains(w));
    match b {
        // control-flow words are told apart from other keywords by their text in `refine`
        "keyword" => if has(&["control", "return", "conditional", "repeat", "exception", "import", "directive", "preproc", "include", "coroutine"]) { K::Control } else { K::Keyword },
        "conditional" | "repeat" | "exception" | "include" | "preproc" | "define" => K::Control,
        "storage" | "boolean" | "self" => K::Keyword,
        "string" => if has(&["escape"]) { K::Escape } else if has(&["regex"]) { K::Regex } else if has(&["key"]) { K::Variable } else { K::String },
        "character" => K::String,
        "escape" => K::Escape,
        "regex" | "regexp" => K::Regex,
        "comment" => K::Comment,
        "number" | "float" => K::Number,
        "constant" => if has(&["numeric", "number", "float", "integer"]) { K::Number } else if has(&["builtin", "language"]) { K::Keyword } else { K::Constant },
        "function" | "method" | "macro" => K::Function,
        "constructor" | "type" | "module" | "namespace" | "class" | "interface" | "enum" | "struct" => K::Type,
        "variable" => if has(&["builtin", "language"]) { K::Keyword } else { K::Variable },
        "identifier" | "property" | "field" | "parameter" | "attribute" => K::Variable,
        "tag" => if has(&["attribute"]) { K::Variable } else if has(&["error"]) { K::Error } else if has(&["delimiter"]) { K::Skip } else { K::Keyword },
        "label" => K::Constant,
        "markup" | "text" => {
            if has(&["heading", "title"]) { K::Keyword }
            else if has(&["raw", "literal", "code"]) { K::String }
            else if has(&["link", "uri", "url", "reference"]) { K::Constant }
            else if has(&["list"]) { K::Keyword }
            else if has(&["quote"]) { K::Comment }
            else if has(&["strong", "bold"]) { K::Constant }
            else { K::Skip }
        }
        // operators and punctuation keep the foreground colour (VS Code behaviour)
        _ => K::Skip,
    }
}

fn is_control(t: Ts, w: &[u8]) -> bool {
    match w {
        b"if" | b"else" | b"elif" | b"elsif" | b"for" | b"while" | b"do" | b"loop" | b"return" | b"break" | b"continue" | b"switch" | b"case" | b"default"
        | b"try" | b"catch" | b"finally" | b"throw" | b"throws" | b"raise" | b"except" | b"import" | b"export" | b"from" | b"await" | b"yield" | b"goto"
        | b"match" | b"select" | b"defer" | b"pass" | b"with" | b"assert" | b"rescue" | b"ensure" | b"unless" | b"when" | b"then" | b"fi" | b"done" | b"esac" | b"foreach" => true,
        b"as" => matches!(t, Ts::Js | Ts::TypeScript | Ts::Tsx | Ts::Python),
        b"use" => t == Ts::Rust,
        b"package" => t == Ts::Go || t == Ts::Java,
        _ => false,
    }
}

/// Final class of one capture: the grammar names alone cannot tell control keywords, `this`, regexes,
/// CSS selectors or JSX components apart, so look at the node kind and its text too.
#[doc(hidden)]
pub fn refine(k: K, t: Ts, node: &str, named: bool, text: &[u8]) -> K {
    if t == Ts::Css {
        match node {
            "class_name" | "id_name" | "tag_name" | "nesting_selector" | "universal_selector" | "namespace_name" => return K::Selector,
            "unit" | "color_value" | "integer_value" | "float_value" => return K::Number,
            "plain_value" => return if text.starts_with(b"--") { K::Variable } else { K::String },
            _ => {}
        }
    }
    match k {
        K::Keyword => {
            if matches!(node, "identifier" | "shorthand_property_identifier" | "property_identifier") {
                return if matches!(text, b"this" | b"self" | b"super" | b"cls" | b"null" | b"nil" | b"undefined" | b"true" | b"false" | b"None" | b"True" | b"False") { K::Keyword } else { K::Variable };
            }
            if node == "doctype" { return K::Keyword; }
            if t == Ts::Css { return if text.starts_with(b"@") { K::Control } else { K::Keyword }; }
            if !named && is_control(t, text) { return K::Control; }
            if node == "tag_name" && matches!(t, Ts::Js | Ts::Tsx) && text.first().is_some_and(|c| c.is_ascii_uppercase()) { return K::Type; }
            K::Keyword
        }
        K::Constant if node == "doctype" => K::Keyword,
        K::String if node == "regex" => K::Regex,
        K::Type if matches!(t, Ts::TypeScript | Ts::Tsx | Ts::Java) && matches!(node, "predefined_type" | "void_type" | "integral_type" | "floating_point_type" | "boolean_type") => K::Keyword,
        k => k,
    }
}

#[doc(hidden)]
pub fn compiled(t: Ts) -> Option<Arc<Compiled>> {
    static C: OnceLock<Mutex<HashMap<Ts, Option<Arc<Compiled>>>>> = OnceLock::new();
    let mut m = C.get_or_init(Default::default).lock().ok()?;
    m.entry(t).or_insert_with(|| {
        let (lang, src) = ts_grammar(t)?;
        let query = Query::new(&lang, &src).ok()?;
        let kinds = query.capture_names().iter().map(|n| kind_of(n)).collect();
        Some(Arc::new(Compiled { lang, query, kinds }))
    }).clone()
}

#[doc(hidden)]
pub fn common_prefix(a: &[u8], b: &[u8]) -> usize {
    let n = a.len().min(b.len());
    let mut i = 0;
    while i + 64 <= n && a[i..i + 64] == b[i..i + 64] { i += 64; }
    while i < n && a[i] == b[i] { i += 1; }
    i
}
#[doc(hidden)]
pub fn common_suffix(a: &[u8], b: &[u8], max: usize) -> usize {
    let n = a.len().min(b.len()).min(max);
    let mut i = 0;
    while i + 64 <= n && a[a.len() - i - 64..a.len() - i] == b[b.len() - i - 64..b.len() - i] { i += 64; }
    while i < n && a[a.len() - 1 - i] == b[b.len() - 1 - i] { i += 1; }
    i
}
#[doc(hidden)]
pub fn point_at(b: &[u8], off: usize) -> Point {
    let h = &b[..off];
    let row = memchr::memchr_iter(b'\n', h).count();
    let col = match memchr::memrchr(b'\n', h) { Some(i) => off - i - 1, None => off };
    Point::new(row, col)
}

pub type Spans = Vec<(Range<usize>, K)>;

/// Spans of `rows` (line start offset in `src`, line text) from a parsed tree; byte ranges inside each row.
#[doc(hidden)]
pub fn ts_line_spans(cm: &Compiled, t: Ts, tree: &Tree, src: &[u8], rows: &[(usize, String)]) -> Vec<Spans> {
    if rows.is_empty() { return vec![]; }
    let start = rows[0].0.min(src.len());
    let last = rows.last().unwrap();
    let end = (last.0 + last.1.len()).min(src.len()).max(start);
    let mut caps: Vec<(usize, usize, usize, K)> = vec![];
    let mut cur = QueryCursor::new();
    cur.set_byte_range(start..end);
    let mut it = cur.matches(&cm.query, tree.root_node(), src);
    while let Some(m) = it.next() {
        for c in m.captures {
            let k = cm.kinds[c.index as usize];
            if k == K::Skip { continue; }
            let r = c.node.byte_range();
            let k = refine(k, t, c.node.kind(), c.node.is_named(), &src[r.start.min(src.len())..r.end.min(src.len())]);
            let (a, b) = (r.start.max(start), r.end.min(end));
            if b > a { caps.push((m.pattern_index, a, b, k)); }
        }
    }
    caps.sort_by_key(|c| c.0);
    let mut paint = vec![K::None; end - start];
    for (_, a, b, k) in caps { paint[a - start..b - start].fill(k); }
    rows.iter().map(|(off, text)| {
        let mut out: Spans = vec![];
        if *off < start || *off > end { return out; }
        let n = text.len().min(end - off);
        let sl = &paint[off - start..off - start + n];
        let mut i = 0;
        while i < n {
            let k = sl[i];
            let mut j = i + 1;
            while j < n && sl[j] == k { j += 1; }
            if k != K::None {
                let (mut a, mut b) = (i, j);
                while a > 0 && !text.is_char_boundary(a) { a -= 1; }
                while b < text.len() && !text.is_char_boundary(b) { b += 1; }
                out.push((a..b, k));
            }
            i = j;
        }
        out
    }).collect()
}

/// Line spans of one row with the line lexers (logs, CSV, generic code, and tree-sitter languages above the limit).
pub fn lex_line(lang: Lang, text: &str, csv_sep: u8) -> Spans {
    match lang {
        Lang::Plain => vec![],
        Lang::Log => lex_log(text),
        Lang::Csv(def) => lex_csv(text, if csv_sep == 0 { def } else { csv_sep }),
        Lang::Generic(cm) => lex_generic(text, cm),
        Lang::Ts(t) => lex_generic(text, t.comment()),
    }
}

/// Separator of a CSV-like file from its first line (`def` when nothing matches; TSV stays tab).
pub fn sniff_csv_sep(first: &str, def: u8) -> u8 {
    if def == b'\t' { return def; }
    let cnt = |c: char| first.matches(c).count();
    [(b',', cnt(',')), (b';', cnt(';')), (b'\t', cnt('\t')), (b'|', cnt('|'))].into_iter().max_by_key(|x| x.1).filter(|x| x.1 > 0).map(|x| x.0).unwrap_or(def)
}

/// Split `text` into rows: (byte offset of the line, line text without its `\n` / `\r\n`).
pub fn rows_of(text: &str) -> Vec<(usize, String)> {
    let mut rows = vec![];
    let mut off = 0;
    for line in text.split_inclusive('\n') {
        rows.push((off, line.trim_end_matches(['\n', '\r']).to_string()));
        off += line.len();
    }
    rows
}

/// Highlight a standalone block of text (a whole file, or one side of a diff hunk) as `lang`, one `Spans` per line
/// of `rows_of(text)`. Tree-sitter up to `TS_LIMIT`, line lexers above that. Blocking; call it off the UI thread.
pub fn highlight_lines(lang: Lang, text: &str) -> Vec<Spans> {
    let rows = rows_of(text);
    if lang == Lang::Plain { return rows.iter().map(|_| vec![]).collect(); }
    if let Lang::Ts(t) = lang {
        if text.len() <= TS_LIMIT {
            if let Some(c) = compiled(t) {
                let mut p = Parser::new();
                if p.set_language(&c.lang).is_ok() {
                    if let Some(tree) = p.parse(text.as_bytes(), None) { return ts_line_spans(&c, t, &tree, text.as_bytes(), &rows); }
                }
            }
        }
    }
    let sep = match lang { Lang::Csv(def) => sniff_csv_sep(rows.first().map(|r| r.1.as_str()).unwrap_or(""), def), _ => 0 };
    rows.iter().map(|r| lex_line(lang, &r.1, sep)).collect()
}

/// Like `highlight_lines`, flattened: byte ranges relative to `text`.
pub fn highlight_block(lang: Lang, text: &str) -> Spans {
    if lang == Lang::Plain || text.is_empty() { return vec![]; }
    let rows = rows_of(text);
    highlight_lines(lang, text).into_iter().zip(&rows).flat_map(|(v, (o, _))| v.into_iter().map(move |(r, k)| (r.start + o..r.end + o, k))).collect()
}

// ---------------------------------------------------------------- line lexers

fn word_kind(w: &str) -> K {
    match w {
        "if" | "else" | "elif" | "for" | "while" | "do" | "return" | "break" | "continue" | "match" | "switch" | "case" | "default" | "try" | "catch"
        | "finally" | "throw" | "throws" | "raise" | "except" | "import" | "from" | "export" | "yield" | "await" | "async" | "goto" | "foreach" | "in" | "then"
        | "fi" | "done" | "esac" | "elsif" | "unless" | "when" | "rescue" | "ensure" | "begin" | "end" | "package" | "use" | "using" | "include" | "require" | "defer" | "select" => K::Control,
        "fn" | "func" | "function" | "def" | "let" | "const" | "var" | "val" | "mut" | "pub" | "static" | "struct" | "enum" | "impl" | "trait" | "type" | "class"
        | "interface" | "extends" | "implements" | "new" | "delete" | "this" | "self" | "super" | "mod" | "module" | "namespace" | "public" | "private" | "protected"
        | "internal" | "abstract" | "final" | "override" | "virtual" | "void" | "int" | "long" | "short" | "char" | "float" | "double" | "bool" | "boolean" | "string"
        | "u8" | "u16" | "u32" | "u64" | "usize" | "i8" | "i16" | "i32" | "i64" | "isize" | "f32" | "f64" | "str" | "where" | "as" | "is" | "not" | "and" | "or" | "lambda"
        | "with" | "pass" | "global" | "local" | "typeof" | "instanceof" | "unsafe" | "extern" | "crate" | "ref" | "move" | "dyn" | "typedef" | "union" | "volatile"
        | "sizeof" | "template" | "typename" | "operator" | "friend" | "inline" | "auto" | "register" | "signed" | "unsigned"
        | "true" | "false" | "null" | "nil" | "None" | "True" | "False" | "undefined" | "NULL" | "nullptr" | "NaN"
        | "SELECT" | "FROM" | "WHERE" | "INSERT" | "UPDATE" | "DELETE" | "CREATE" | "TABLE" | "JOIN" | "ON" | "GROUP" | "ORDER" | "BY" | "AND" | "OR" | "NOT" | "AS" | "INTO" | "VALUES"
        | "FROM_" | "RUN" | "CMD" | "COPY" | "ADD" | "ENV" | "ARG" | "EXPOSE" | "WORKDIR" | "ENTRYPOINT" | "VOLUME" | "USER" | "LABEL" => K::Keyword,
        _ => K::None,
    }
}

fn sql_kind(w: &str) -> K {
    if w.len() > 12 { return K::None; }
    let mut buf = [0u8; 12];
    for (d, c) in buf.iter_mut().zip(w.bytes()) { *d = c.to_ascii_lowercase(); }
    match std::str::from_utf8(&buf[..w.len()]).unwrap_or("") {
        "select" | "from" | "where" | "insert" | "into" | "values" | "update" | "set" | "delete" | "create" | "table" | "alter" | "drop" | "index" | "view"
        | "join" | "left" | "right" | "inner" | "outer" | "full" | "cross" | "on" | "group" | "by" | "order" | "having" | "limit" | "offset" | "union" | "all"
        | "distinct" | "as" | "and" | "or" | "not" | "null" | "is" | "in" | "like" | "between" | "exists" | "case" | "when" | "then" | "else" | "end"
        | "primary" | "key" | "foreign" | "references" | "default" | "constraint" | "begin" | "commit" | "rollback" | "with" | "asc" | "desc" | "using"
        | "true" | "false" | "unique" | "check" | "trigger" | "procedure" | "function" | "returns" | "return" | "declare" | "if" | "while" | "database" | "schema" => K::Keyword,
        "int" | "integer" | "bigint" | "smallint" | "varchar" | "char" | "text" | "date" | "datetime" | "timestamp" | "boolean" | "bool" | "float" | "double"
        | "decimal" | "numeric" | "serial" | "uuid" | "json" | "jsonb" | "blob" | "real" | "bit" | "money" => K::Type,
        "count" | "sum" | "avg" | "min" | "max" | "coalesce" | "now" | "upper" | "lower" | "length" | "cast" | "concat" | "substring" | "trim" | "round" => K::Function,
        _ => K::None,
    }
}

pub fn lex_generic(t: &str, cm: Cm) -> Spans {
    let b = t.as_bytes();
    let mut out: Spans = vec![];
    let n = b.len();
    let first = b.iter().position(|c| !c.is_ascii_whitespace()).unwrap_or(n);
    if cm == Cm::Md {
        if first < n {
            let r = first..n;
            if b[first] == b'#' { out.push((r, K::Keyword)); }
            else if t[first..].starts_with("```") || t[first..].starts_with("~~~") { out.push((r, K::String)); }
            else if b[first] == b'>' { out.push((r, K::Comment)); }
            else if matches!(b[first], b'-' | b'*' | b'+') && b.get(first + 1) == Some(&b' ') { out.push((first..first + 1, K::Keyword)); }
        }
        return out;
    }
    if cm == Cm::Slash && first < n && b[first] == b'*' && matches!(b.get(first + 1), None | Some(b' ') | Some(b'/')) { out.push((first..n, K::Comment)); return out; }
    let mut i = 0;
    while i < n {
        let c = b[i];
        let prev_ws = i == 0 || b[i - 1].is_ascii_whitespace();
        match c {
            b'/' if cm == Cm::Slash && b.get(i + 1) == Some(&b'/') => { out.push((i..n, K::Comment)); return out; }
            b'/' if matches!(cm, Cm::Slash | Cm::Sql) && b.get(i + 1) == Some(&b'*') => {
                let e = t[i + 2..].find("*/").map(|x| i + 2 + x + 2).unwrap_or(n);
                out.push((i..e, K::Comment)); i = e;
            }
            b'#' if cm == Cm::Hash && prev_ws => { out.push((i..n, K::Comment)); return out; }
            b'-' if matches!(cm, Cm::Dash | Cm::Sql) && b.get(i + 1) == Some(&b'-') => { out.push((i..n, K::Comment)); return out; }
            b';' if cm == Cm::Semi && i == first => { out.push((i..n, K::Comment)); return out; }
            b'#' if cm == Cm::Semi && i == first => { out.push((i..n, K::Comment)); return out; }
            b'"' | b'`' | b'\'' => {
                let mut j = i + 1;
                let mut closed = false;
                while j < n { if b[j] == b'\\' { j += 2; continue; } if b[j] == c { closed = true; break; } j += 1; }
                if c == b'\'' && !closed { i += 1; continue; }
                let e = (j + 1).min(n);
                out.push((i..e, K::String)); i = e;
            }
            b'0'..=b'9' if i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_') => {
                let mut j = i + 1;
                while j < n && (b[j].is_ascii_alphanumeric() || b[j] == b'.' || b[j] == b'_') { j += 1; }
                out.push((i..j, K::Number)); i = j;
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                let mut j = i + 1;
                while j < n && (b[j].is_ascii_alphanumeric() || b[j] == b'_') { j += 1; }
                let k = if cm == Cm::Sql { sql_kind(&t[i..j]) } else { word_kind(&t[i..j]) };
                if k != K::None { out.push((i..j, k)); }
                i = j;
            }
            _ => i += 1,
        }
    }
    out
}

fn digits(b: &[u8], i: usize, n: usize) -> bool { i + n <= b.len() && b[i..i + n].iter().all(|c| c.is_ascii_digit()) }

/// Timestamp at `i`: yyyy-mm-dd[T ]hh:mm:ss[.fff][Z], or hh:mm:ss[.fff]. Returns end.
fn timestamp(b: &[u8], i: usize) -> Option<usize> {
    let mut j = i;
    if digits(b, j, 4) && b.get(j + 4) == Some(&b'-') && digits(b, j + 5, 2) && b.get(j + 7) == Some(&b'-') && digits(b, j + 8, 2) {
        j += 10;
        if matches!(b.get(j), Some(b'T') | Some(b' ')) && digits(b, j + 1, 2) && b.get(j + 3) == Some(&b':') { j += 1; } else { return Some(j); }
    }
    if digits(b, j, 2) && b.get(j + 2) == Some(&b':') && digits(b, j + 3, 2) {
        j += 5;
        if b.get(j) == Some(&b':') && digits(b, j + 1, 2) { j += 3; }
        if matches!(b.get(j), Some(b'.') | Some(b',')) && digits(b, j + 1, 1) { j += 1; while digits(b, j, 1) { j += 1; } }
        if b.get(j) == Some(&b'Z') { j += 1; }
        else if matches!(b.get(j), Some(b'+') | Some(b'-')) && digits(b, j + 1, 2) && b.get(j + 3) == Some(&b':') && digits(b, j + 4, 2) { j += 6; }
        return Some(j);
    }
    if j > i { Some(j) } else { None }
}

fn ipv4(b: &[u8], i: usize) -> Option<usize> {
    let mut j = i;
    for part in 0..4 {
        let s = j;
        while j < b.len() && b[j].is_ascii_digit() && j - s < 3 { j += 1; }
        if j == s { return None; }
        if part < 3 { if b.get(j) != Some(&b'.') { return None; } j += 1; }
    }
    if b.get(j) == Some(&b':') && digits(b, j + 1, 1) { j += 1; while digits(b, j, 1) { j += 1; } }
    Some(j)
}

pub fn lex_log(t: &str) -> Spans {
    let b = t.as_bytes();
    let n = b.len();
    let mut out: Spans = vec![];
    let tr = t.trim_start();
    if tr.starts_with("at ") || tr.starts_with("... ") || tr.starts_with("Caused by") { out.push((n - tr.len()..n, K::Dim)); return out; }
    let mut i = 0;
    while i < n {
        let c = b[i];
        let boundary = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        if c.is_ascii_digit() && boundary {
            if let Some(e) = timestamp(b, i) { out.push((i..e, K::Number)); i = e; continue; }
            if let Some(e) = ipv4(b, i) { out.push((i..e, K::Type)); i = e; continue; }
            let mut j = i + 1;
            while j < n && (b[j].is_ascii_alphanumeric() || b[j] == b'.') { j += 1; }
            if b[i..j].iter().all(|c| c.is_ascii_digit() || *c == b'.') { out.push((i..j, K::Constant)); }
            i = j; continue;
        }
        if c == b'"' {
            let mut j = i + 1;
            while j < n && b[j] != b'"' { if b[j] == b'\\' { j += 1; } j += 1; }
            let e = (j + 1).min(n);
            out.push((i..e, K::String)); i = e; continue;
        }
        if c.is_ascii_alphabetic() && boundary {
            let mut j = i + 1;
            while j < n && b[j].is_ascii_alphabetic() { j += 1; }
            let w = &t[i..j];
            let bracket = i > 0 && matches!(b[i - 1], b'[' | b'<');
            let upper = w.len() >= 3 && w.bytes().all(|c| c.is_ascii_uppercase());
            if upper || bracket {
                let k = match w.to_ascii_uppercase().as_str() {
                    "ERROR" | "ERR" | "FATAL" | "CRITICAL" | "CRIT" | "SEVERE" | "PANIC" | "EMERG" | "ALERT" | "FAIL" | "FAILED" | "EXCEPTION" => K::Error,
                    "WARN" | "WARNING" => K::Warn,
                    "INFO" | "NOTICE" => K::Info,
                    "DEBUG" | "TRACE" | "VERBOSE" => K::Dim,
                    _ => K::None,
                };
                if k != K::None { out.push((i..j, k)); }
            }
            i = j; continue;
        }
        i += 1;
    }
    out
}

pub fn lex_csv(t: &str, sep: u8) -> Spans {
    let b = t.as_bytes();
    let n = b.len();
    let mut out: Spans = vec![];
    let (mut i, mut col) = (0usize, 0u8);
    let mut start = 0;
    let mut inq = false;
    while i <= n {
        let end = i == n;
        if !end && b[i] == b'"' { inq = !inq; }
        if end || (!inq && b[i] == sep) {
            if i > start { out.push((start..i, K::Col(col))); }
            if !end { out.push((i..i + 1, K::Dim)); }
            col = col.wrapping_add(1);
            start = i + 1;
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_spans_are_absolute_across_lines() {
        let text = "fn a() {}\r\n// note\nlet s = \"x\";\n";
        let v = highlight_block(Lang::Ts(Ts::Rust), text);
        let at = |w: &str| { let i = text.find(w).unwrap(); v.iter().find(|(r, _)| r.start <= i && i < r.end).map(|x| x.1) };
        assert_eq!(at("fn"), Some(K::Keyword));
        assert_eq!(at("// note"), Some(K::Comment));
        assert_eq!(at("\"x\""), Some(K::String));
        assert!(v.iter().all(|(r, _)| text.is_char_boundary(r.start) && text.is_char_boundary(r.end) && r.end <= text.len()));
        assert!(highlight_block(Lang::Plain, text).is_empty());
        assert_eq!(highlight_lines(Lang::Ts(Ts::Rust), text).len(), 3);
    }

    #[test]
    fn csv_and_big_files_use_lexers() {
        assert_eq!(sniff_csv_sep("a;b;c", b','), b';');
        let big = "// c\n".repeat(TS_LIMIT / 5 + 10);
        let v = highlight_lines(Lang::Ts(Ts::Rust), &big);
        assert_eq!(v[0], vec![(0..4, K::Comment)]);
    }
}
