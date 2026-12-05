//! JSON / JSONC / JSON Lines / YAML / TOML -> one ordered `Node` tree.
//! Limits: depth 64, 200k nodes, 5 MB input. Never recurses deeper than ~130 frames.

use std::collections::HashMap;
use yaml_rust2::parser::{MarkedEventReceiver, Parser};
use yaml_rust2::scanner::{Marker, TScalarStyle};
use yaml_rust2::Event;

pub const MAX_TREE_DEPTH: usize = 64;
pub const MAX_NODES: usize = 200_000;
pub const MAX_TREE_INPUT: usize = 5 * 1024 * 1024;
pub const MAX_PREVIEW: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Null,
    Bool,
    Num,
    Str,
    Array,
    Object,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// Object key; None for the root and array items.
    pub key: Option<String>,
    pub kind: Kind,
    /// Scalar text (truncated to 2000 chars); empty for containers.
    pub preview: String,
    pub children: Vec<Node>,
    /// Real child count of a container (may exceed `children.len()` when truncated).
    pub len: usize,
    /// JSON-pointer style path, `~` -> `~0`, `/` -> `~1`; root is "".
    pub path: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParseError {
    pub line: usize,
    pub col: usize,
    pub msg: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tree {
    pub root: Node,
    pub truncated: bool,
    pub error: Option<ParseError>,
}

impl Node {
    fn new(kind: Kind, preview: String) -> Node {
        Node { key: None, kind, preview, children: Vec::new(), len: 0, path: String::new() }
    }

    pub fn is_container(&self) -> bool {
        matches!(self.kind, Kind::Array | Kind::Object)
    }

    /// Case-insensitive substring match on key or scalar text.
    pub fn matches(&self, query: &str) -> bool {
        self.matches_lower(&query.to_lowercase())
    }

    fn matches_lower(&self, q: &str) -> bool {
        if q.is_empty() {
            return false;
        }
        self.key.as_deref().is_some_and(|k| k.to_lowercase().contains(q))
            || (!self.is_container() && self.preview.to_lowercase().contains(q))
    }

    /// Pre-order flattening (iterative).
    pub fn flatten(&self) -> Vec<&Node> {
        let mut out = Vec::new();
        let mut st = vec![self];
        while let Some(n) = st.pop() {
            out.push(n);
            st.extend(n.children.iter().rev());
        }
        out
    }
}

impl Tree {
    /// Matching nodes in document order, at most `limit`.
    pub fn search(&self, query: &str, limit: usize) -> Vec<&Node> {
        let q = query.to_lowercase();
        self.root.flatten().into_iter().filter(|n| n.matches_lower(&q)).take(limit).collect()
    }
}

// ---------- helpers ----------

fn cut(s: &str) -> String {
    if s.len() <= MAX_PREVIEW || s.chars().count() <= MAX_PREVIEW {
        return s.to_string();
    }
    let mut t: String = s.chars().take(MAX_PREVIEW).collect();
    t.push('…');
    t
}

fn esc(seg: &str) -> String {
    seg.replace('~', "~0").replace('/', "~1")
}

fn line_col(src: &str, off: usize) -> (usize, usize) {
    let mut off = off.min(src.len());
    while !src.is_char_boundary(off) {
        off -= 1;
    }
    let head = &src[..off];
    let line = head.bytes().filter(|&b| b == b'\n').count() + 1;
    let col = head.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    (line, col)
}

fn err_tree(line: usize, col: usize, msg: impl Into<String>, truncated: bool) -> Tree {
    Tree {
        root: Node::new(Kind::Null, String::new()),
        truncated,
        error: Some(ParseError { line, col, msg: msg.into() }),
    }
}

fn too_big() -> Tree {
    err_tree(0, 0, "input exceeds 5 MB", true)
}

/// Assign paths, prune anything deeper than the depth cap. Recursion bounded (<= ~130).
fn finalize(n: &mut Node, path: String, depth: usize, trunc: &mut bool) {
    n.path = path;
    if depth >= MAX_TREE_DEPTH && !n.children.is_empty() {
        n.children.clear();
        *trunc = true;
    }
    let is_arr = n.kind == Kind::Array;
    let base = n.path.clone();
    for (i, c) in n.children.iter_mut().enumerate() {
        let seg = if is_arr { i.to_string() } else { esc(c.key.as_deref().unwrap_or("")) };
        finalize(c, format!("{base}/{seg}"), depth + 1, trunc);
    }
}

fn done(mut root: Node, mut truncated: bool, error: Option<ParseError>) -> Tree {
    finalize(&mut root, String::new(), 0, &mut truncated);
    Tree { root, truncated, error }
}

struct Ctx {
    nodes: usize,
    truncated: bool,
}

// ---------- JSON ----------

fn from_json(v: serde_json::Value, key: Option<String>, depth: usize, cx: &mut Ctx) -> Node {
    use serde_json::Value as V;
    cx.nodes += 1;
    let mut n = match v {
        V::Null => Node::new(Kind::Null, "null".into()),
        V::Bool(b) => Node::new(Kind::Bool, b.to_string()),
        V::Number(x) => Node::new(Kind::Num, x.to_string()),
        V::String(s) => Node::new(Kind::Str, cut(&s)),
        V::Array(a) => {
            let mut n = Node::new(Kind::Array, String::new());
            n.len = a.len();
            if depth >= MAX_TREE_DEPTH {
                cx.truncated |= !a.is_empty();
            } else {
                for x in a {
                    if cx.nodes >= MAX_NODES {
                        cx.truncated = true;
                        break;
                    }
                    n.children.push(from_json(x, None, depth + 1, cx));
                }
            }
            n
        }
        V::Object(o) => {
            let mut n = Node::new(Kind::Object, String::new());
            n.len = o.len();
            if depth >= MAX_TREE_DEPTH {
                cx.truncated |= !o.is_empty();
            } else {
                for (k, x) in o {
                    if cx.nodes >= MAX_NODES {
                        cx.truncated = true;
                        break;
                    }
                    n.children.push(from_json(x, Some(k), depth + 1, cx));
                }
            }
            n
        }
    };
    n.key = key;
    n
}

/// Blank `//` and `/* */` comments (newlines kept so line/col stay valid) and trailing commas.
fn strip_jsonc(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut it = src.chars().peekable();
    let (mut in_str, mut esc_next) = (false, false);
    let mut pending_comma: Option<usize> = None; // byte index in `out`
    while let Some(c) = it.next() {
        if in_str {
            out.push(c);
            if esc_next {
                esc_next = false;
            } else if c == '\\' {
                esc_next = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        match c {
            '"' => {
                in_str = true;
                pending_comma = None;
                out.push(c);
            }
            '/' if it.peek() == Some(&'/') => {
                out.push(' ');
                while let Some(&d) = it.peek() {
                    if d == '\n' {
                        break;
                    }
                    it.next();
                    out.push(' ');
                }
            }
            '/' if it.peek() == Some(&'*') => {
                it.next();
                out.push_str("  ");
                let mut prev = ' ';
                for d in it.by_ref() {
                    out.push(if d == '\n' { '\n' } else { ' ' });
                    if prev == '*' && d == '/' {
                        break;
                    }
                    prev = d;
                }
            }
            ',' => {
                pending_comma = Some(out.len());
                out.push(c);
            }
            '}' | ']' => {
                if let Some(i) = pending_comma.take() {
                    out.replace_range(i..i + 1, " ");
                }
                out.push(c);
            }
            c if c.is_whitespace() => out.push(c),
            _ => {
                pending_comma = None;
                out.push(c);
            }
        }
    }
    out
}

fn json_err(e: &serde_json::Error) -> ParseError {
    ParseError { line: e.line(), col: e.column(), msg: e.to_string() }
}

pub fn parse_json(src: &str) -> Tree {
    if src.len() > MAX_TREE_INPUT {
        return too_big();
    }
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let v = match serde_json::from_str::<serde_json::Value>(src) {
        Ok(v) => Ok(v),
        Err(e) => {
            // Lenient fallback: JSONC (comments, trailing commas).
            match serde_json::from_str::<serde_json::Value>(&strip_jsonc(src)) {
                Ok(v) => Ok(v),
                Err(_) => Err(e),
            }
        }
    };
    match v {
        Ok(v) => {
            let mut cx = Ctx { nodes: 0, truncated: false };
            let root = from_json(v, None, 0, &mut cx);
            done(root, cx.truncated, None)
        }
        Err(e) => {
            let pe = json_err(&e);
            err_tree(pe.line, pe.col, pe.msg, false)
        }
    }
}

/// One JSON value per non-empty line -> Array. Stops at the first bad line (rows so far kept).
pub fn parse_jsonl(src: &str) -> Tree {
    if src.len() > MAX_TREE_INPUT {
        return too_big();
    }
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let mut cx = Ctx { nodes: 1, truncated: false };
    let mut root = Node::new(Kind::Array, String::new());
    let mut error = None;
    for (i, line) in src.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        if cx.nodes >= MAX_NODES {
            cx.truncated = true;
            break;
        }
        match serde_json::from_str::<serde_json::Value>(line) {
            Ok(v) => {
                root.len += 1;
                root.children.push(from_json(v, None, 1, &mut cx));
            }
            Err(e) => {
                error = Some(ParseError { line: i + 1, col: e.column(), msg: e.to_string() });
                break;
            }
        }
    }
    done(root, cx.truncated, error)
}

// ---------- TOML ----------

fn from_toml(v: toml::Value, key: Option<String>, depth: usize, cx: &mut Ctx) -> Node {
    use toml::Value as V;
    cx.nodes += 1;
    let mut n = match v {
        V::Boolean(b) => Node::new(Kind::Bool, b.to_string()),
        V::Integer(i) => Node::new(Kind::Num, i.to_string()),
        V::Float(f) => Node::new(Kind::Num, f.to_string()),
        V::String(s) => Node::new(Kind::Str, cut(&s)),
        V::Datetime(d) => Node::new(Kind::Str, d.to_string()),
        V::Array(a) => {
            let mut n = Node::new(Kind::Array, String::new());
            n.len = a.len();
            if depth >= MAX_TREE_DEPTH {
                cx.truncated |= !a.is_empty();
            } else {
                for x in a {
                    if cx.nodes >= MAX_NODES {
                        cx.truncated = true;
                        break;
                    }
                    n.children.push(from_toml(x, None, depth + 1, cx));
                }
            }
            n
        }
        V::Table(t) => {
            let mut n = Node::new(Kind::Object, String::new());
            n.len = t.len();
            if depth >= MAX_TREE_DEPTH {
                cx.truncated |= !t.is_empty();
            } else {
                for (k, x) in t {
                    if cx.nodes >= MAX_NODES {
                        cx.truncated = true;
                        break;
                    }
                    n.children.push(from_toml(x, Some(k), depth + 1, cx));
                }
            }
            n
        }
    };
    n.key = key;
    n
}

pub fn parse_toml(src: &str) -> Tree {
    if src.len() > MAX_TREE_INPUT {
        return too_big();
    }
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    match toml::from_str::<toml::Table>(src) {
        Ok(t) => {
            let mut cx = Ctx { nodes: 0, truncated: false };
            let root = from_toml(toml::Value::Table(t), None, 0, &mut cx);
            done(root, cx.truncated, None)
        }
        Err(e) => {
            let (line, col) = e.span().map_or((0, 0), |s| line_col(src, s.start));
            err_tree(line, col, e.message().to_string(), false)
        }
    }
}

// ---------- YAML ----------

/// Global budget (preview + key bytes, incl. alias/anchor copies) for one YAML parse.
pub const MAX_YAML_BYTES: usize = 32 * 1024 * 1024;
/// Max nodes copied by anchors/aliases in one parse (bounds clone time).
const MAX_COPY_NODES: usize = 2 * MAX_NODES;
const NODE_OVERHEAD: usize = 64;

struct Built {
    node: Node,
    size: usize,
    height: usize,
    bytes: usize,
}

struct Frame {
    node: Node,
    size: usize,
    height: usize,
    bytes: usize,
    anchor: usize,
    is_map: bool,
    expect_key: bool,
    pending_key: Option<String>,
}

#[derive(Default)]
struct Yb {
    stack: Vec<Frame>,
    docs: Vec<Node>,
    anchors: HashMap<usize, Built>,
    count: usize,
    bytes: usize,
    copied: usize,
    skip: usize,
    truncated: bool,
}

fn yaml_scalar(v: &str, style: TScalarStyle, tag: Option<&yaml_rust2::parser::Tag>) -> Node {
    if let Some(t) = tag {
        if t.suffix == "str" {
            return Node::new(Kind::Str, cut(v));
        }
    }
    if style != TScalarStyle::Plain {
        return Node::new(Kind::Str, cut(v));
    }
    let kind = match v {
        "" | "~" | "null" | "Null" | "NULL" => Kind::Null,
        "true" | "True" | "TRUE" | "false" | "False" | "FALSE" => Kind::Bool,
        ".inf" | ".Inf" | ".INF" | "-.inf" | "-.Inf" | "-.INF" | "+.inf" | ".nan" | ".NaN" | ".NAN" => Kind::Num,
        _ => {
            let f = v.as_bytes().first().copied().unwrap_or(b'x');
            let l = v.as_bytes().last().copied().unwrap_or(b'x');
            let numeric_shape = (f.is_ascii_digit() || matches!(f, b'+' | b'-' | b'.'))
                && (l.is_ascii_digit() || l == b'.');
            if numeric_shape
                && (v.parse::<i64>().is_ok()
                    || v.parse::<f64>().is_ok()
                    || v.strip_prefix("0x").is_some_and(|h| i64::from_str_radix(h, 16).is_ok())
                    || v.strip_prefix("0o").is_some_and(|h| i64::from_str_radix(h, 8).is_ok()))
            {
                Kind::Num
            } else {
                Kind::Str
            }
        }
    };
    let preview = if kind == Kind::Null { "null".to_string() } else { cut(v) };
    Node::new(kind, preview)
}

impl Yb {
    fn add(&mut self, b: Built) {
        let Some(top) = self.stack.last_mut() else {
            self.docs.push(b.node);
            return;
        };
        let mut b = b;
        if top.is_map {
            if top.expect_key {
                top.pending_key = Some(match b.node.kind {
                    Kind::Array => "[array]".to_string(),
                    Kind::Object => "[object]".to_string(),
                    _ => std::mem::take(&mut b.node.preview),
                });
                top.expect_key = false;
                return;
            }
            b.node.key = top.pending_key.take();
            top.expect_key = true;
        }
        top.node.len += 1;
        if self.count >= MAX_NODES {
            self.truncated = true;
            return;
        }
        self.count += b.size;
        top.bytes += b.bytes + b.node.key.as_ref().map_or(0, |k| k.len());
        top.size += b.size;
        top.height = top.height.max(b.height + 1);
        top.node.children.push(b.node);
    }

    fn leaf(&mut self, node: Node, anchor: usize) {
        let bytes = node.preview.len() + NODE_OVERHEAD;
        self.bytes += bytes;
        let b = Built { node, size: 1, height: 0, bytes };
        if anchor > 0 {
            self.store_anchor(anchor, &b);
        }
        // a scalar in key position counts as a node only when used as value (handled in add)
        self.add(b);
    }

    fn start(&mut self, is_map: bool, anchor: usize) {
        if self.stack.len() >= MAX_TREE_DEPTH {
            self.truncated = true;
            self.skip = 1;
            let mut n = Node::new(if is_map { Kind::Object } else { Kind::Array }, String::new());
            n.len = 0;
            self.add(Built { node: n, size: 1, height: 0, bytes: NODE_OVERHEAD });
            return;
        }
        let node = Node::new(if is_map { Kind::Object } else { Kind::Array }, String::new());
        self.stack.push(Frame {
            node,
            size: 1,
            height: 0,
            bytes: NODE_OVERHEAD,
            anchor,
            is_map,
            expect_key: true,
            pending_key: None,
        });
    }

    fn end(&mut self) {
        let Some(f) = self.stack.pop() else { return };
        let b = Built { node: f.node, size: f.size, height: f.height, bytes: f.bytes };
        self.bytes += NODE_OVERHEAD;
        if f.anchor > 0 {
            self.store_anchor(f.anchor, &b);
        }
        self.add(b);
    }

    /// Anchor copies count against the byte and copy budgets (nested anchors cannot multiply).
    fn store_anchor(&mut self, id: usize, b: &Built) {
        if self.anchors.len() >= MAX_NODES
            || self.bytes + b.bytes > MAX_YAML_BYTES
            || self.copied + b.size > MAX_COPY_NODES
        {
            self.truncated = true;
            return;
        }
        self.bytes += b.bytes;
        self.copied += b.size;
        self.anchors.insert(id, Built { node: b.node.clone(), size: b.size, height: b.height, bytes: b.bytes });
    }
}

impl MarkedEventReceiver for Yb {
    fn on_event(&mut self, ev: Event, _m: Marker) {
        if self.skip > 0 {
            match ev {
                Event::SequenceStart(..) | Event::MappingStart(..) => self.skip += 1,
                Event::SequenceEnd | Event::MappingEnd => self.skip -= 1,
                _ => {}
            }
            return;
        }
        match ev {
            Event::DocumentStart => {
                self.anchors.clear();
                self.stack.clear();
            }
            Event::Scalar(v, style, anchor, tag) => {
                let n = yaml_scalar(&v, style, tag.as_ref());
                self.leaf(n, anchor);
            }
            Event::SequenceStart(a, _) => self.start(false, a),
            Event::MappingStart(a, _) => self.start(true, a),
            Event::SequenceEnd | Event::MappingEnd => self.end(),
            Event::Alias(id) => {
                let depth = self.stack.len();
                let key_pos = self.stack.last().is_some_and(|t| t.is_map && t.expect_key);
                let placeholder = || Built {
                    node: Node::new(Kind::Str, "*alias (expansion limit)".into()),
                    size: 1,
                    height: 0,
                    bytes: 24 + NODE_OVERHEAD,
                };
                let b = match self.anchors.get(&id) {
                    // key position: never clone the anchored tree, only its (short) scalar text
                    Some(a) if key_pos => {
                        let pv = if a.node.is_container() { 0 } else { a.node.preview.len() };
                        if self.bytes + pv <= MAX_YAML_BYTES {
                            self.bytes += pv;
                            let mut n = Node::new(a.node.kind, String::new());
                            if pv > 0 {
                                n.preview = a.node.preview.clone();
                            }
                            Built { node: n, size: 1, height: 0, bytes: pv + NODE_OVERHEAD }
                        } else {
                            self.truncated = true;
                            placeholder()
                        }
                    }
                    Some(a)
                        if self.count + a.size <= MAX_NODES
                            && depth + a.height < MAX_TREE_DEPTH
                            && self.bytes + a.bytes <= MAX_YAML_BYTES
                            && self.copied + a.size <= MAX_COPY_NODES =>
                    {
                        self.bytes += a.bytes;
                        self.copied += a.size;
                        Built { node: a.node.clone(), size: a.size, height: a.height, bytes: a.bytes }
                    }
                    _ => {
                        // expansion cap hit (billion-laughs safe) or unknown anchor
                        self.truncated = true;
                        placeholder()
                    }
                };
                self.add(b);
            }
            _ => {}
        }
    }
}

pub fn parse_yaml(src: &str) -> Tree {
    if src.len() > MAX_TREE_INPUT {
        return too_big();
    }
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let mut yb = Yb::default();
    // Drive the event stream ourselves: `Parser::load` recurses per nesting level (stack overflow).
    let mut p = Parser::new_from_str(src);
    let res = loop {
        match p.next_token() {
            Ok((ev, m)) => {
                let end = ev == Event::StreamEnd;
                yb.on_event(ev, m);
                if end {
                    break Ok(());
                }
            }
            Err(e) => break Err(e),
        }
    };
    let error = res.err().map(|e| ParseError {
        line: e.marker().line(),
        col: e.marker().col() + 1,
        msg: e.info().to_string(),
    });
    let truncated = yb.truncated;
    let mut docs = std::mem::take(&mut yb.docs);
    let root = match docs.len() {
        0 => Node::new(Kind::Null, "null".into()),
        1 => docs.remove(0),
        n => {
            let mut r = Node::new(Kind::Array, String::new());
            r.len = n;
            r.children = docs;
            r
        }
    };
    done(root, truncated, error)
}
