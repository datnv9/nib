//! File-kind detection and mermaid helpers for the structured previews.

use crate::{Block, Doc, Item};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Structured {
    Csv,
    Tsv,
    Json,
    Jsonc,
    JsonLines,
    Yaml,
    Toml,
    Mermaid,
}

/// By file extension (case-insensitive).
pub fn detect_kind(path: &Path) -> Option<Structured> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "csv" => Structured::Csv,
        "tsv" => Structured::Tsv,
        "json" => Structured::Json,
        "jsonc" => Structured::Jsonc,
        "jsonl" | "ndjson" => Structured::JsonLines,
        "yaml" | "yml" => Structured::Yaml,
        "toml" => Structured::Toml,
        "mmd" | "mermaid" => Structured::Mermaid,
        _ => return None,
    })
}

/// Parse a tree-shaped kind; None for Csv/Tsv/Mermaid.
pub fn parse_tree(kind: Structured, src: &str) -> Option<crate::Tree> {
    Some(match kind {
        Structured::Json | Structured::Jsonc => crate::parse_json(src),
        Structured::JsonLines => crate::parse_jsonl(src),
        Structured::Yaml => crate::parse_yaml(src),
        Structured::Toml => crate::parse_toml(src),
        _ => return None,
    })
}

/// True for a fenced-code info string naming mermaid (`mermaid`, `mmd`; extra words ignored).
pub fn is_mermaid_lang(lang: &str) -> bool {
    let w = lang.split_whitespace().next().unwrap_or("");
    w.eq_ignore_ascii_case("mermaid") || w.eq_ignore_ascii_case("mmd")
}

#[derive(Debug, Clone, PartialEq)]
pub struct MermaidBlock {
    /// 1-based source line of the fence (0 unknown).
    pub line: u32,
    pub text: String,
}

/// All mermaid fenced blocks in document order (including inside quotes and list items).
pub fn extract_mermaid(doc: &Doc) -> Vec<MermaidBlock> {
    fn walk(blocks: &[Block], out: &mut Vec<MermaidBlock>) {
        for b in blocks {
            match b {
                Block::Code { lang: Some(l), text, line } if is_mermaid_lang(l) => {
                    out.push(MermaidBlock { line: *line, text: text.clone() })
                }
                Block::Quote(inner) => walk(inner, out),
                Block::List { items, .. } => {
                    for Item { blocks, .. } in items {
                        walk(blocks, out)
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(&doc.blocks, &mut out);
    out
}
