//! nib-md: Markdown and HTML to one renderer-agnostic document model.
//! Pure Rust, no GUI dependency. Never emits raw HTML; never executes anything.

mod entities;
mod html;
mod md;
mod path;
mod csv;
mod structured;
mod tree;

pub use csv::{parse_csv, CsvOpts, Table};
pub use path::{safe_local_path, Resolved};
pub use structured::{detect_kind, extract_mermaid, is_mermaid_lang, parse_tree, MermaidBlock, Structured};
pub use tree::{parse_json, parse_jsonl, parse_toml, parse_yaml, Kind, Node, ParseError, Tree};

/// Inputs larger than this are cut (at a char boundary) and `Doc::truncated` is set.
pub const MAX_INPUT: usize = 5 * 1024 * 1024;
/// Maximum container / inline nesting kept in the model.
pub const MAX_DEPTH: usize = 50;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Doc {
    pub blocks: Vec<Block>,
    /// `<title>` of an HTML document (None for Markdown).
    pub title: Option<String>,
    /// True when the input exceeded `MAX_INPUT` and only the head was parsed.
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Align {
    #[default]
    None,
    Left,
    Center,
    Right,
}

/// `line` is the 1-based source line (Markdown only; 0 = unknown, always 0 for HTML).
#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Heading { level: u8, inlines: Vec<Inline>, line: u32 },
    Para { inlines: Vec<Inline>, line: u32 },
    Code { lang: Option<String>, text: String, line: u32 },
    Quote(Vec<Block>),
    List { ordered: bool, start: u64, items: Vec<Item>, line: u32 },
    Table { align: Vec<Align>, head: Vec<Vec<Inline>>, rows: Vec<Vec<Vec<Inline>>>, line: u32 },
    Rule,
    Image { src: String, alt: String, title: Option<String> },
}

impl Block {
    /// Source line, 0 when unknown.
    pub fn line(&self) -> u32 {
        match self {
            Block::Heading { line, .. }
            | Block::Para { line, .. }
            | Block::Code { line, .. }
            | Block::List { line, .. }
            | Block::Table { line, .. } => *line,
            _ => 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub checked: Option<bool>,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Inline {
    Text(String),
    Code(String),
    Emph(Vec<Inline>),
    Strong(Vec<Inline>),
    Strike(Vec<Inline>),
    Link { href: String, children: Vec<Inline> },
    Image { src: String, alt: String },
    Break,
}

pub fn parse_markdown(src: &str) -> Doc {
    md::parse(src)
}

pub fn parse_html(src: &str) -> Doc {
    html::parse(src)
}

pub(crate) fn truncate(s: &str) -> (&str, bool) {
    if s.len() <= MAX_INPUT {
        return (s, false);
    }
    let mut e = MAX_INPUT;
    while !s.is_char_boundary(e) {
        e -= 1;
    }
    (&s[..e], true)
}
