use crate::{truncate, Align, Block, Doc, Inline, Item, MAX_DEPTH};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag};

#[derive(PartialEq)]
enum K {
    Root,
    Quote,
    List,
    Item,
    Heading(u8),
    Para,
    Code,
    Emph,
    Strong,
    Strike,
    Link(String),
    Image(String),
    Table,
    THead,
    TRow,
    Cell,
    Html,
    Pass,
}

struct F {
    k: K,
    line: u32,
    inl: Vec<Inline>,
    blocks: Vec<Block>,
    items: Vec<Item>,
    text: String,
    lang: Option<String>,
    ordered: bool,
    start: u64,
    checked: Option<bool>,
    align: Vec<Align>,
    head: Vec<Vec<Inline>>,
    rows: Vec<Vec<Vec<Inline>>>,
    cells: Vec<Vec<Inline>>,
    img_title: Option<String>,
}

impl F {
    fn new(k: K, line: u32) -> F {
        F {
            k,
            line,
            inl: vec![],
            blocks: vec![],
            items: vec![],
            text: String::new(),
            lang: None,
            ordered: false,
            start: 1,
            checked: None,
            align: vec![],
            head: vec![],
            rows: vec![],
            cells: vec![],
            img_title: None,
        }
    }
    /// Tight list items carry bare inlines: turn them into a paragraph before a block starts.
    fn flush(&mut self) {
        if !self.inl.is_empty() && matches!(self.k, K::Item | K::Quote | K::Root | K::Pass) {
            let inlines = std::mem::take(&mut self.inl);
            self.blocks.push(Block::Para { inlines, line: self.line });
        }
    }
}

fn is_block(k: &K) -> bool {
    matches!(
        k,
        K::Para | K::Heading(_) | K::Quote | K::Code | K::List | K::Table | K::Html
    )
}

fn push_inline(top: &mut F, n: Inline) {
    if let Inline::Text(t) = &n {
        if let Some(Inline::Text(prev)) = top.inl.last_mut() {
            prev.push_str(t);
            return;
        }
    }
    top.inl.push(n);
}

fn url_end(b: u8) -> bool {
    b.is_ascii_whitespace() || matches!(b, b'<' | b'>' | b'"')
}

/// Linkify bare http(s) URLs in plain text.
fn autolink(t: &str, out: &mut F) {
    let bytes = t.as_bytes();
    let mut last = 0;
    let mut i = 0;
    while i < t.len() {
        if bytes[i] == b'h' && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()) {
            let scheme = if t[i..].starts_with("https://") {
                8
            } else if t[i..].starts_with("http://") {
                7
            } else {
                0
            };
            if scheme > 0 {
                let mut end = i;
                while end < t.len() && !url_end(bytes[end]) {
                    end += 1;
                }
                while end > i
                    && matches!(bytes[end - 1], b'.' | b',' | b';' | b':' | b'!' | b'?' | b')' | b'\'')
                {
                    end -= 1;
                }
                if end > i + scheme {
                    if last < i {
                        push_inline(out, Inline::Text(t[last..i].to_string()));
                    }
                    let url = t[i..end].to_string();
                    out.inl.push(Inline::Link { href: url.clone(), children: vec![Inline::Text(url)] });
                    last = end;
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }
    if last < t.len() {
        push_inline(out, Inline::Text(t[last..].to_string()));
    }
}

fn close(st: &mut Vec<F>) {
    let mut f = st.pop().unwrap();
    let p = st.last_mut().unwrap();
    match f.k {
        K::Root => {}
        K::Para => {
            let mut inl = std::mem::take(&mut f.inl);
            if inl.len() == 1 && matches!(inl[0], Inline::Image { .. }) {
                if let Some(Inline::Image { src, alt }) = inl.pop() {
                    p.blocks.push(Block::Image { src, alt, title: f.img_title.take() });
                    return;
                }
            }
            p.blocks.push(Block::Para { inlines: inl, line: f.line });
        }
        K::Heading(level) => {
            p.blocks.push(Block::Heading { level, inlines: f.inl, line: f.line });
        }
        K::Quote => {
            f.flush();
            p.blocks.push(Block::Quote(f.blocks));
        }
        K::Code => {
            let text = f.text;
            p.blocks.push(Block::Code { lang: f.lang, text, line: f.line });
        }
        K::List => {
            p.blocks.push(Block::List { ordered: f.ordered, start: f.start, items: f.items, line: f.line });
        }
        K::Item => {
            f.flush();
            if p.k == K::List {
                p.items.push(Item { checked: f.checked, blocks: f.blocks });
            } else {
                p.blocks.extend(f.blocks);
            }
        }
        K::Table => {
            p.blocks.push(Block::Table { align: f.align, head: f.head, rows: f.rows, line: f.line });
        }
        K::THead => p.head = f.cells,
        K::TRow => p.rows.push(f.cells),
        K::Cell => p.cells.push(f.inl),
        K::Html => {
            if p.k != K::Html {
                p.blocks.extend(crate::html::parse(&f.text).blocks);
            }
        }
        K::Emph => p.inl.push(Inline::Emph(f.inl)),
        K::Strong => p.inl.push(Inline::Strong(f.inl)),
        K::Strike => p.inl.push(Inline::Strike(f.inl)),
        K::Link(href) => p.inl.push(Inline::Link { href, children: f.inl }),
        K::Image(src) => {
            p.img_title = f.img_title.take();
            p.inl.push(Inline::Image { src, alt: f.text });
        }
        K::Pass => {
            f.flush();
            p.blocks.extend(f.blocks);
            p.inl.extend(f.inl);
        }
    }
}

pub fn parse(src: &str) -> Doc {
    let (src, truncated) = truncate(src);
    let mut starts = vec![0usize];
    for (i, b) in src.bytes().enumerate() {
        if b == b'\n' {
            starts.push(i + 1);
        }
    }
    let line_of = |off: usize| starts.partition_point(|&s| s <= off) as u32;

    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut st: Vec<F> = vec![F::new(K::Root, 0)];

    for (ev, range) in Parser::new_ext(src, opts).into_offset_iter() {
        let line = line_of(range.start);
        match ev {
            Event::Start(tag) => {
                let mut f = match tag {
                    Tag::Paragraph => F::new(K::Para, line),
                    Tag::Heading { level, .. } => F::new(K::Heading(level as u8), line),
                    Tag::BlockQuote(_) => F::new(K::Quote, line),
                    Tag::CodeBlock(kind) => {
                        let mut f = F::new(K::Code, line);
                        if let CodeBlockKind::Fenced(info) = kind {
                            let l = info.split_whitespace().next().unwrap_or("");
                            if !l.is_empty() {
                                f.lang = Some(l.to_string());
                            }
                        }
                        f
                    }
                    Tag::HtmlBlock => F::new(K::Html, line),
                    Tag::List(s) => {
                        let mut f = F::new(K::List, line);
                        f.ordered = s.is_some();
                        f.start = s.unwrap_or(1);
                        f
                    }
                    Tag::Item => F::new(K::Item, line),
                    Tag::Table(a) => {
                        let mut f = F::new(K::Table, line);
                        f.align = a
                            .iter()
                            .map(|x| match x {
                                Alignment::None => Align::None,
                                Alignment::Left => Align::Left,
                                Alignment::Center => Align::Center,
                                Alignment::Right => Align::Right,
                            })
                            .collect();
                        f
                    }
                    Tag::TableHead => F::new(K::THead, line),
                    Tag::TableRow => F::new(K::TRow, line),
                    Tag::TableCell => F::new(K::Cell, line),
                    Tag::Emphasis => F::new(K::Emph, line),
                    Tag::Strong => F::new(K::Strong, line),
                    Tag::Strikethrough => F::new(K::Strike, line),
                    Tag::Link { dest_url, .. } => F::new(K::Link(dest_url.to_string()), line),
                    Tag::Image { dest_url, title, .. } => {
                        let mut f = F::new(K::Image(dest_url.to_string()), line);
                        if !title.is_empty() {
                            f.img_title = Some(title.to_string());
                        }
                        f
                    }
                    _ => F::new(K::Pass, line),
                };
                if st.len() >= MAX_DEPTH
                    && matches!(
                        f.k,
                        K::Quote | K::List | K::Item | K::Emph | K::Strong | K::Strike | K::Link(_)
                    )
                {
                    f.k = K::Pass;
                }
                if is_block(&f.k) {
                    st.last_mut().unwrap().flush();
                }
                st.push(f);
            }
            Event::End(_) => {
                if st.len() > 1 {
                    close(&mut st);
                }
            }
            Event::Text(t) => {
                let in_link = st.iter().any(|f| matches!(f.k, K::Link(_)));
                let top = st.last_mut().unwrap();
                match top.k {
                    K::Code | K::Image(_) | K::Html => top.text.push_str(&t),
                    _ if in_link => push_inline(top, Inline::Text(t.to_string())),
                    _ => autolink(&t, top),
                }
            }
            Event::Code(c) => {
                let top = st.last_mut().unwrap();
                if matches!(top.k, K::Image(_)) {
                    top.text.push_str(&c);
                } else {
                    top.inl.push(Inline::Code(c.to_string()));
                }
            }
            Event::Html(h) => {
                let top = st.last_mut().unwrap();
                if top.k == K::Html {
                    top.text.push_str(&h);
                }
            }
            Event::InlineHtml(h) => {
                let name: String = h
                    .trim_start_matches('<')
                    .trim_start_matches('/')
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect::<String>()
                    .to_ascii_lowercase();
                let top = st.last_mut().unwrap();
                if name == "br" && !matches!(top.k, K::Image(_) | K::Code) {
                    top.inl.push(Inline::Break);
                }
            }
            Event::SoftBreak => {
                let top = st.last_mut().unwrap();
                match top.k {
                    K::Image(_) => top.text.push(' '),
                    K::Code | K::Html => {}
                    _ => push_inline(top, Inline::Text(" ".into())),
                }
            }
            Event::HardBreak => {
                let top = st.last_mut().unwrap();
                if !matches!(top.k, K::Image(_) | K::Code) {
                    top.inl.push(Inline::Break);
                }
            }
            Event::Rule => {
                let top = st.last_mut().unwrap();
                top.flush();
                top.blocks.push(Block::Rule);
            }
            Event::TaskListMarker(b) => {
                if let Some(f) = st.iter_mut().rev().find(|f| f.k == K::Item) {
                    f.checked = Some(b);
                }
            }
            _ => {}
        }
    }
    while st.len() > 1 {
        close(&mut st);
    }
    let mut root = st.pop().unwrap();
    root.flush();
    Doc { blocks: root.blocks, title: None, truncated }
}
