//! Lenient, small HTML to model converter. Hand-rolled tokenizer + streaming builder.
//! Limitations: CSS/inline style ignored; `<u>` is mapped to emphasis; nested tables inside
//! a cell are flattened to text; no line numbers; scripts, styles, iframes, objects, forms
//! controls, svg, templates, comments and `<head>` (except `<title>`) are dropped.

use crate::entities::decode;
use crate::{truncate, Align, Block, Doc, Inline, Item, MAX_DEPTH};

const RAW_SKIP: &[&str] = &[
    "script", "style", "iframe", "object", "noscript", "textarea", "select", "button",
    "template", "svg", "noembed",
];

enum Tok {
    Text(String),
    Start { name: String, attrs: Vec<(String, String)> },
    End(String),
    Title(String),
}

fn is_name_end(c: u8) -> bool {
    c.is_ascii_whitespace() || c == b'/' || c == b'>'
}

/// Returns (content_end, index after the closing '>').
fn skip_raw(lower: &str, from: usize, name: &str) -> (usize, usize) {
    let n = lower.len();
    let pat = format!("</{name}");
    match lower[from..].find(&pat) {
        Some(p) => {
            let ce = from + p;
            let after = match lower.as_bytes()[ce..].iter().position(|&c| c == b'>') {
                Some(q) => ce + q + 1,
                None => n,
            };
            (ce, after)
        }
        None => (n, n),
    }
}

fn tokenize(src: &str, f: &mut dyn FnMut(Tok)) {
    let lower = src.to_ascii_lowercase();
    let b = src.as_bytes();
    let n = b.len();
    let mut i = 0;
    while i < n {
        let lt = b[i..].iter().position(|&c| c == b'<').map_or(n, |p| i + p);
        if lt > i {
            f(Tok::Text(src[i..lt].to_string()));
            i = lt;
        }
        if i >= n {
            break;
        }
        let nx = b.get(i + 1).copied().unwrap_or(0);
        if src[i..].starts_with("<!--") {
            if src[i..].starts_with("<!-->") {
                i += 5;
            } else if src[i..].starts_with("<!--->") {
                i += 6;
            } else {
                match src[i + 4..].find("-->") {
                    Some(p) => i = i + 4 + p + 3,
                    None => break,
                }
            }
        } else if nx == b'!' || nx == b'?' {
            match b[i..].iter().position(|&c| c == b'>') {
                Some(p) => i += p + 1,
                None => break,
            }
        } else if nx == b'/' && b.get(i + 2).is_some_and(|c| c.is_ascii_alphabetic()) {
            let mut j = i + 2;
            while j < n && !is_name_end(b[j]) {
                j += 1;
            }
            let name = lower[i + 2..j].to_string();
            match b[j..].iter().position(|&c| c == b'>') {
                Some(p) => i = j + p + 1,
                None => break,
            }
            f(Tok::End(name));
        } else if nx.is_ascii_alphabetic() {
            let mut j = i + 1;
            while j < n && !is_name_end(b[j]) {
                j += 1;
            }
            let name = lower[i + 1..j].to_string();
            let mut attrs: Vec<(String, String)> = Vec::new();
            let mut selfc = false;
            let mut closed = false;
            loop {
                while j < n && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j >= n {
                    break;
                }
                if b[j] == b'>' {
                    j += 1;
                    closed = true;
                    break;
                }
                if b[j] == b'/' {
                    if b.get(j + 1) == Some(&b'>') {
                        selfc = true;
                        j += 2;
                        closed = true;
                        break;
                    }
                    j += 1;
                    continue;
                }
                let s = j;
                while j < n && !(b[j].is_ascii_whitespace() || matches!(b[j], b'=' | b'>' | b'/')) {
                    j += 1;
                }
                if j == s {
                    j += 1; // stray '='
                    continue;
                }
                let an = lower[s..j].to_string();
                while j < n && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                let mut val = String::new();
                if j < n && b[j] == b'=' {
                    j += 1;
                    while j < n && b[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < n && (b[j] == b'"' || b[j] == b'\'') {
                        let q = b[j];
                        j += 1;
                        let vs = j;
                        while j < n && b[j] != q {
                            j += 1;
                        }
                        val = decode(&src[vs..j]);
                        if j < n {
                            j += 1;
                        }
                    } else {
                        let vs = j;
                        while j < n && !(b[j].is_ascii_whitespace() || b[j] == b'>') {
                            j += 1;
                        }
                        val = decode(&src[vs..j]);
                    }
                }
                if attrs.len() < 32 {
                    attrs.push((an, val));
                }
            }
            if !closed {
                break;
            }
            i = j;
            if name == "title" && !selfc {
                let (ce, after) = skip_raw(&lower, i, "title");
                f(Tok::Title(src[i..ce].to_string()));
                i = after;
            } else if RAW_SKIP.contains(&name.as_str()) && !selfc {
                i = skip_raw(&lower, i, &name).1;
            } else {
                f(Tok::Start { name, attrs });
            }
        } else {
            f(Tok::Text("<".into()));
            i += 1;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum CK {
    Root,
    Quote,
    List,
    Item,
    Table,
    Row,
    Cell,
}

struct Cell {
    inl: Vec<Inline>,
    th: bool,
    align: Align,
}

struct Cont {
    k: CK,
    blocks: Vec<Block>,
    items: Vec<Item>,
    ordered: bool,
    start: u64,
    checked: Option<bool>,
    cells: Vec<Cell>,
    rows: Vec<Vec<Cell>>,
    th: bool,
    align: Align,
}

impl Cont {
    fn new(k: CK) -> Cont {
        Cont {
            k,
            blocks: vec![],
            items: vec![],
            ordered: false,
            start: 1,
            checked: None,
            cells: vec![],
            rows: vec![],
            th: false,
            align: Align::None,
        }
    }
}

#[derive(Clone)]
enum IK {
    Root,
    Emph,
    Strong,
    Strike,
    Code,
    Link(String),
}

struct IFr {
    tag: &'static str,
    kind: IK,
    v: Vec<Inline>,
}

struct Pre {
    text: String,
    lang: Option<String>,
}

struct B {
    conts: Vec<Cont>,
    inl: Vec<IFr>,
    heading: Option<u8>,
    pre: Option<Pre>,
    head_skip: bool,
    title: Option<String>,
}

fn attr<'a>(attrs: &'a [(String, String)], n: &str) -> Option<&'a str> {
    attrs.iter().find(|(k, _)| k == n).map(|(_, v)| v.as_str())
}

fn is_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

fn collapse(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev = false;
    for ch in s.chars() {
        if is_ws(ch) {
            if !prev {
                out.push(' ');
            }
            prev = true;
        } else {
            out.push(ch);
            prev = false;
        }
    }
    out
}

fn text_of(v: &[Inline], out: &mut String) {
    for n in v {
        match n {
            Inline::Text(s) | Inline::Code(s) => out.push_str(s),
            Inline::Break => out.push(' '),
            Inline::Emph(c) | Inline::Strong(c) | Inline::Strike(c) => text_of(c, out),
            Inline::Link { children, .. } => text_of(children, out),
            Inline::Image { alt, .. } => out.push_str(alt),
        }
    }
}

fn trim_run(mut run: Vec<Inline>) -> Vec<Inline> {
    loop {
        match run.last_mut() {
            Some(Inline::Break) => {
                run.pop();
            }
            Some(Inline::Text(s)) => {
                let t = s.trim_end_matches(is_ws).len();
                s.truncate(t);
                if s.is_empty() {
                    run.pop();
                } else {
                    break;
                }
            }
            _ => break,
        }
    }
    loop {
        match run.first_mut() {
            Some(Inline::Break) => {
                run.remove(0);
            }
            Some(Inline::Text(s)) => {
                let t = s.trim_start_matches(is_ws).to_string();
                if t.is_empty() {
                    run.remove(0);
                } else {
                    *s = t;
                    break;
                }
            }
            _ => break,
        }
    }
    run
}

fn flatten(blocks: Vec<Block>) -> Vec<Inline> {
    let mut out: Vec<Inline> = Vec::new();
    for b in blocks {
        let part: Vec<Inline> = match b {
            Block::Para { inlines, .. } | Block::Heading { inlines, .. } => inlines,
            Block::Code { text, .. } => vec![Inline::Code(text)],
            Block::Quote(bs) => flatten(bs),
            Block::List { items, .. } => {
                let mut v = vec![];
                for it in items {
                    if !v.is_empty() {
                        v.push(Inline::Text(" ".into()));
                    }
                    v.extend(flatten(it.blocks));
                }
                v
            }
            Block::Table { head, rows, .. } => {
                let mut v = vec![];
                for cell in head.into_iter().chain(rows.into_iter().flatten()) {
                    if !v.is_empty() {
                        v.push(Inline::Text(" ".into()));
                    }
                    v.extend(cell);
                }
                v
            }
            Block::Image { src, alt, .. } => vec![Inline::Image { src, alt }],
            Block::Rule => vec![],
        };
        if part.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(Inline::Text(" ".into()));
        }
        out.extend(part);
    }
    out
}

fn parse_align(a: Option<&str>) -> Align {
    match a.map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("left") => Align::Left,
        Some("center") => Align::Center,
        Some("right") => Align::Right,
        _ => Align::None,
    }
}

fn group(name: &str) -> Option<&'static str> {
    Some(match name {
        "b" | "strong" => "b",
        "i" | "em" | "cite" | "dfn" | "var" | "u" | "ins" => "i",
        "s" | "strike" | "del" => "s",
        "code" | "kbd" | "samp" | "tt" => "code",
        "a" => "a",
        _ => return None,
    })
}

fn is_blockish(name: &str) -> bool {
    matches!(
        name,
        "p" | "div" | "section" | "article" | "header" | "footer" | "main" | "nav" | "aside"
            | "address" | "figure" | "figcaption" | "details" | "summary" | "dl" | "dt" | "dd"
            | "fieldset" | "legend" | "center" | "body" | "html" | "form" | "caption" | "thead"
            | "tbody" | "tfoot" | "hgroup" | "menu" | "dir"
    )
}

impl B {
    fn new() -> B {
        B {
            conts: vec![Cont::new(CK::Root)],
            inl: vec![IFr { tag: "", kind: IK::Root, v: vec![] }],
            heading: None,
            pre: None,
            head_skip: false,
            title: None,
        }
    }

    fn top(&mut self) -> &mut Cont {
        self.conts.last_mut().unwrap()
    }

    fn push_cont(&mut self, k: CK) -> bool {
        if self.conts.len() >= MAX_DEPTH {
            return false;
        }
        self.conts.push(Cont::new(k));
        true
    }

    fn pop_inl(&mut self) {
        let f = self.inl.pop().unwrap();
        let node = match f.kind {
            IK::Root => return,
            IK::Emph => Inline::Emph(f.v),
            IK::Strong => Inline::Strong(f.v),
            IK::Strike => Inline::Strike(f.v),
            IK::Code => {
                let mut s = String::new();
                text_of(&f.v, &mut s);
                Inline::Code(s)
            }
            IK::Link(href) => Inline::Link { href, children: f.v },
        };
        let empty = match &node {
            Inline::Emph(v) | Inline::Strong(v) | Inline::Strike(v) => v.is_empty(),
            Inline::Code(s) => s.is_empty(),
            Inline::Link { children, .. } => children.is_empty(),
            _ => false,
        };
        if !empty {
            self.inl.last_mut().unwrap().v.push(node);
        }
    }

    fn flush(&mut self) {
        let saved: Vec<(&'static str, IK)> =
            self.inl[1..].iter().map(|f| (f.tag, f.kind.clone())).collect();
        while self.inl.len() > 1 {
            self.pop_inl();
        }
        let run = std::mem::take(&mut self.inl[0].v);
        for (tag, kind) in saved {
            self.inl.push(IFr { tag, kind, v: vec![] });
        }
        let run = trim_run(run);
        if run.is_empty() {
            return;
        }
        let blk = if let Some(level) = self.heading {
            Block::Heading { level, inlines: run, line: 0 }
        } else if run.len() == 1 && matches!(run[0], Inline::Image { .. }) {
            match run.into_iter().next() {
                Some(Inline::Image { src, alt }) => Block::Image { src, alt, title: None },
                _ => return,
            }
        } else {
            Block::Para { inlines: run, line: 0 }
        };
        self.emit(blk);
    }

    fn block_break(&mut self) {
        self.flush();
        self.heading = None;
    }

    fn emit(&mut self, blk: Block) {
        match self.top().k {
            CK::List => {
                if self.push_cont(CK::Item) {
                    self.top().blocks.push(blk);
                }
            }
            CK::Table | CK::Row => {}
            _ => self.top().blocks.push(blk),
        }
    }

    fn close_cont(&mut self) {
        self.flush();
        if self.conts.len() <= 1 {
            return;
        }
        let c = self.conts.pop().unwrap();
        match c.k {
            CK::Root => {}
            CK::Quote => {
                if !c.blocks.is_empty() {
                    self.emit(Block::Quote(c.blocks));
                }
            }
            CK::List => {
                if !c.items.is_empty() {
                    self.emit(Block::List { ordered: c.ordered, start: c.start, items: c.items, line: 0 });
                }
            }
            CK::Item => {
                let it = Item { checked: c.checked, blocks: c.blocks };
                if self.top().k == CK::List {
                    self.top().items.push(it);
                } else {
                    for b in it.blocks {
                        self.emit(b);
                    }
                }
            }
            CK::Cell => {
                if self.top().k == CK::Row {
                    let inl = trim_run(flatten(c.blocks));
                    self.top().cells.push(Cell { inl, th: c.th, align: c.align });
                }
            }
            CK::Row => {
                if self.top().k == CK::Table && !c.cells.is_empty() {
                    self.top().rows.push(c.cells);
                }
            }
            CK::Table => {
                let mut rows = c.rows;
                if rows.is_empty() {
                    return;
                }
                let head_row = if rows[0].iter().all(|x| x.th) { Some(rows.remove(0)) } else { None };
                let ncols = rows
                    .iter()
                    .map(|r| r.len())
                    .chain(head_row.iter().map(|r| r.len()))
                    .max()
                    .unwrap_or(0);
                let align_src: Vec<Align> = match (&head_row, rows.first()) {
                    (Some(h), _) => h.iter().map(|x| x.align).collect(),
                    (None, Some(r)) => r.iter().map(|x| x.align).collect(),
                    _ => vec![],
                };
                let mut align = align_src;
                align.resize(ncols, Align::None);
                let pad = |r: Vec<Cell>| -> Vec<Vec<Inline>> {
                    let mut v: Vec<Vec<Inline>> = r.into_iter().map(|x| x.inl).collect();
                    v.resize_with(ncols, Vec::new);
                    v
                };
                let head = head_row.map(pad).unwrap_or_default();
                let rows = rows.into_iter().map(pad).collect();
                self.emit(Block::Table { align, head, rows, line: 0 });
            }
        }
    }

    /// Close containers down to and including the nearest `k`; no-op if a `stop` kind
    /// is met first or `k` is not on the stack.
    fn close_to(&mut self, k: CK, stop: &[CK]) {
        self.flush();
        let mut found = false;
        for c in self.conts.iter().skip(1).rev() {
            if c.k == k {
                found = true;
                break;
            }
            if stop.contains(&c.k) {
                break;
            }
        }
        if !found {
            return;
        }
        while self.conts.len() > 1 {
            let was = self.top().k;
            self.close_cont();
            if was == k {
                break;
            }
        }
    }

    fn open_inl(&mut self, tag: &'static str, kind: IK) {
        if self.inl.len() >= MAX_DEPTH {
            return;
        }
        self.inl.push(IFr { tag, kind, v: vec![] });
    }

    fn close_inl(&mut self, tag: &'static str) {
        if let Some(p) = self.inl.iter().rposition(|f| f.tag == tag) {
            if p > 0 {
                while self.inl.len() > p {
                    self.pop_inl();
                }
            }
        }
    }

    fn ends_space(&self) -> bool {
        for f in self.inl.iter().rev() {
            if let Some(l) = f.v.last() {
                return match l {
                    Inline::Text(s) => s.ends_with(' '),
                    Inline::Break => true,
                    _ => false,
                };
            }
        }
        true
    }

    fn push_inline(&mut self, n: Inline) {
        self.inl.last_mut().unwrap().v.push(n);
    }

    fn text(&mut self, raw: &str) {
        let dec = decode(raw);
        if let Some(p) = &mut self.pre {
            p.text.push_str(&dec.replace("\r\n", "\n"));
            return;
        }
        if self.head_skip {
            return;
        }
        let mut s = collapse(&dec);
        if s.starts_with(' ') && self.ends_space() {
            s.remove(0);
        }
        if s.is_empty() {
            return;
        }
        let v = &mut self.inl.last_mut().unwrap().v;
        if let Some(Inline::Text(prev)) = v.last_mut() {
            prev.push_str(&s);
        } else {
            v.push(Inline::Text(s));
        }
    }

    fn end_pre(&mut self) {
        if let Some(p) = self.pre.take() {
            let t = p.text.strip_prefix('\n').unwrap_or(&p.text).trim_end_matches('\n').to_string();
            if !t.is_empty() {
                self.emit(Block::Code { lang: p.lang, text: t, line: 0 });
            }
        }
    }

    fn start(&mut self, name: &str, attrs: &[(String, String)]) {
        if self.pre.is_some() {
            match name {
                "br" => self.pre.as_mut().unwrap().text.push('\n'),
                "code" => {
                    let p = self.pre.as_mut().unwrap();
                    if p.lang.is_none() {
                        if let Some(c) = attr(attrs, "class") {
                            p.lang = c
                                .split_whitespace()
                                .find_map(|w| w.strip_prefix("language-").or_else(|| w.strip_prefix("lang-")))
                                .map(str::to_string);
                        }
                    }
                }
                _ => {}
            }
            return;
        }
        if self.head_skip {
            match name {
                "body" => self.head_skip = false,
                "meta" | "link" | "base" | "head" | "html" => return,
                _ => self.head_skip = false,
            }
        }
        if let Some(g) = group(name) {
            let kind = match g {
                "b" => IK::Strong,
                "i" => IK::Emph,
                "s" => IK::Strike,
                "code" => IK::Code,
                _ => match attr(attrs, "href").map(str::trim) {
                    Some(h) if !h.is_empty() => IK::Link(h.to_string()),
                    _ => return,
                },
            };
            self.open_inl(g, kind);
            return;
        }
        match name {
            "head" => {
                self.head_skip = true;
            }
            "br" => self.push_inline(Inline::Break),
            "hr" => {
                self.block_break();
                self.emit(Block::Rule);
            }
            "img" => {
                if let Some(src) = attr(attrs, "src").map(str::trim).filter(|s| !s.is_empty()) {
                    let alt = collapse(attr(attrs, "alt").unwrap_or(""));
                    self.push_inline(Inline::Image { src: src.to_string(), alt });
                }
            }
            "input" => {
                if attr(attrs, "type").is_some_and(|t| t.eq_ignore_ascii_case("checkbox"))
                    && self.top().k == CK::Item
                {
                    self.top().checked = Some(attr(attrs, "checked").is_some());
                }
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.flush();
                self.heading = Some(name.as_bytes()[1] - b'0');
            }
            "pre" => {
                self.block_break();
                self.pre = Some(Pre { text: String::new(), lang: None });
            }
            "ul" | "ol" => {
                self.block_break();
                if self.push_cont(CK::List) {
                    let c = self.top();
                    c.ordered = name == "ol";
                    c.start = attr(attrs, "start").and_then(|s| s.trim().parse().ok()).unwrap_or(1);
                }
            }
            "li" => {
                self.block_break();
                self.close_to(CK::Item, &[CK::List]);
                if self.top().k != CK::List && self.push_cont(CK::List) {
                    // implicit list for stray <li>
                }
                if self.top().k == CK::List {
                    self.push_cont(CK::Item);
                }
            }
            "blockquote" => {
                self.block_break();
                self.push_cont(CK::Quote);
            }
            "table" => {
                self.block_break();
                self.push_cont(CK::Table);
            }
            "tr" => {
                self.block_break();
                self.close_to(CK::Row, &[CK::Table]);
                if self.top().k == CK::Table {
                    self.push_cont(CK::Row);
                }
            }
            "th" | "td" => {
                self.block_break();
                self.close_to(CK::Cell, &[CK::Table, CK::Row]);
                if self.top().k == CK::Table {
                    self.push_cont(CK::Row);
                }
                if self.top().k == CK::Row && self.push_cont(CK::Cell) {
                    let c = self.top();
                    c.th = name == "th";
                    c.align = parse_align(attr(attrs, "align"));
                }
            }
            _ if is_blockish(name) => self.block_break(),
            _ => {}
        }
    }

    fn end(&mut self, name: &str) {
        if self.pre.is_some() {
            if name == "pre" {
                self.end_pre();
            }
            return;
        }
        if let Some(g) = group(name) {
            self.close_inl(g);
            return;
        }
        match name {
            "head" => self.head_skip = false,
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => self.block_break(),
            "ul" | "ol" => {
                self.block_break();
                self.close_to(CK::List, &[]);
            }
            "li" => {
                self.block_break();
                self.close_to(CK::Item, &[CK::List]);
            }
            "blockquote" => {
                self.block_break();
                self.close_to(CK::Quote, &[]);
            }
            "table" => {
                self.block_break();
                self.close_to(CK::Table, &[]);
            }
            "tr" => {
                self.block_break();
                self.close_to(CK::Row, &[CK::Table]);
            }
            "th" | "td" => {
                self.block_break();
                self.close_to(CK::Cell, &[CK::Table, CK::Row]);
            }
            _ if is_blockish(name) => self.block_break(),
            _ => {}
        }
    }

    fn finish(mut self) -> (Vec<Block>, Option<String>) {
        self.end_pre();
        self.block_break();
        while self.conts.len() > 1 {
            self.close_cont();
        }
        self.flush();
        (self.conts.pop().unwrap().blocks, self.title)
    }
}

pub fn parse(src: &str) -> Doc {
    let (src, truncated) = truncate(src);
    let mut b = B::new();
    tokenize(src, &mut |t| match t {
        Tok::Text(s) => b.text(&s),
        Tok::Start { name, attrs } => b.start(&name, &attrs),
        Tok::End(n) => b.end(&n),
        Tok::Title(raw) => {
            if b.title.is_none() {
                let t = collapse(&decode(&raw)).trim().to_string();
                if !t.is_empty() {
                    b.title = Some(t.chars().take(500).collect());
                }
            }
        }
    });
    let (blocks, title) = b.finish();
    Doc { blocks, title, truncated }
}
