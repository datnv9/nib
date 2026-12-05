//! Hand-rolled RFC 4180 CSV/TSV parser (a ~100 line state machine is smaller than any csv crate).

pub const MAX_INPUT: usize = 5 * 1024 * 1024;
pub const MAX_ROWS: usize = 200_000;
pub const MAX_CELL_CHARS: usize = 4096;
pub const MAX_COLS: usize = 16_384;

#[derive(Debug, Clone, Default)]
pub struct CsvOpts {
    /// None = auto-detect among `,` `;` tab `|`.
    pub delim: Option<u8>,
    /// None = heuristic.
    pub has_header: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub headers: Option<Vec<String>>,
    /// Every row is padded to `cols`.
    pub rows: Vec<Vec<String>>,
    pub cols: usize,
    /// A limit (input size, rows, columns, cell length) was hit.
    pub truncated: bool,
    pub delim: u8,
}

const CANDIDATES: [u8; 4] = [b',', b';', b'\t', b'|'];

fn detect_delim(b: &[u8]) -> u8 {
    // Count candidates per line (outside quotes) for the first 20 lines / 64 KB.
    let mut lines: Vec<[u32; 4]> = vec![[0; 4]];
    let mut in_q = false;
    for &c in b.iter().take(64 * 1024) {
        match c {
            b'"' => in_q = !in_q,
            b'\n' if !in_q => {
                if lines.len() >= 20 {
                    break;
                }
                lines.push([0; 4]);
            }
            _ if !in_q => {
                if let Some(i) = CANDIDATES.iter().position(|&d| d == c) {
                    lines.last_mut().unwrap()[i] += 1;
                }
            }
            _ => {}
        }
    }
    let mut best = (0usize, 0u32, b',');
    for (i, &d) in CANDIDATES.iter().enumerate() {
        let mut freq: Vec<(u32, usize)> = Vec::new();
        for l in &lines {
            let n = l[i];
            if n == 0 {
                continue;
            }
            match freq.iter_mut().find(|f| f.0 == n) {
                Some(f) => f.1 += 1,
                None => freq.push((n, 1)),
            }
        }
        if let Some(&(n, k)) = freq.iter().max_by_key(|f| (f.1, f.0)) {
            if (k, n) > (best.0, best.1) {
                best = (k, n, d);
            }
        }
    }
    best.2
}

fn push_cell(row: &mut Vec<String>, cell: &mut Vec<u8>, truncated: &mut bool) {
    if row.len() >= MAX_COLS {
        *truncated = true;
        cell.clear();
        return;
    }
    let mut s = String::from_utf8_lossy(cell).into_owned();
    cell.clear();
    if s.len() > MAX_CELL_CHARS && s.chars().count() > MAX_CELL_CHARS {
        let cut = s.char_indices().nth(MAX_CELL_CHARS).map(|(i, _)| i).unwrap_or(s.len());
        s.truncate(cut);
        *truncated = true;
    }
    row.push(s);
}

fn is_numeric(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty() && t.parse::<f64>().is_ok() && t.bytes().all(|c| c.is_ascii_digit() || b"+-.eE".contains(&c))
}

fn looks_like_header(first: &[String], rest: &[Vec<String>]) -> bool {
    if rest.is_empty() || first.is_empty() {
        return false;
    }
    if first.iter().any(|c| c.trim().is_empty() || is_numeric(c)) {
        return false;
    }
    let mut seen: Vec<&str> = first.iter().map(|s| s.trim()).collect();
    seen.sort_unstable();
    seen.windows(2).all(|w| w[0] != w[1])
}

pub fn parse_csv(src: &str, opts: &CsvOpts) -> Table {
    let mut truncated = false;
    let mut s = src.strip_prefix('\u{feff}').unwrap_or(src);
    if s.len() > MAX_INPUT {
        let mut e = MAX_INPUT;
        while !s.is_char_boundary(e) {
            e -= 1;
        }
        s = &s[..e];
        truncated = true;
    }
    let b = s.as_bytes();
    let delim = opts.delim.unwrap_or_else(|| detect_delim(b));

    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut cell: Vec<u8> = Vec::new();
    let (mut in_q, mut at_start, mut quoted) = (false, true, false);
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if in_q {
            if c == b'"' {
                if b.get(i + 1) == Some(&b'"') {
                    cell.push(b'"');
                    i += 1;
                } else {
                    in_q = false;
                }
            } else if cell.len() < MAX_CELL_CHARS * 4 + 8 {
                cell.push(c);
            } else {
                truncated = true;
            }
            i += 1;
            continue;
        }
        if c == b'"' && at_start {
            in_q = true;
            quoted = true;
            at_start = false;
        } else if c == delim {
            push_cell(&mut row, &mut cell, &mut truncated);
            at_start = true;
        } else if c == b'\n' || c == b'\r' {
            if c == b'\r' && b.get(i + 1) == Some(&b'\n') {
                i += 1;
            }
            if !(row.is_empty() && cell.is_empty() && !quoted) {
                push_cell(&mut row, &mut cell, &mut truncated);
                rows.push(std::mem::take(&mut row));
            }
            cell.clear();
            at_start = true;
            quoted = false;
            if rows.len() >= MAX_ROWS {
                truncated = true;
                break;
            }
        } else {
            at_start = false;
            if cell.len() < MAX_CELL_CHARS * 4 + 8 {
                cell.push(c);
            } else {
                truncated = true;
            }
        }
        i += 1;
    }
    if rows.len() < MAX_ROWS && !(row.is_empty() && cell.is_empty() && !quoted) {
        push_cell(&mut row, &mut cell, &mut truncated);
        rows.push(row);
    }

    let header = match opts.has_header {
        Some(h) => h && !rows.is_empty(),
        None => rows.first().is_some_and(|f| looks_like_header(f, &rows[1..])),
    };
    let headers = if header { Some(rows.remove(0)) } else { None };
    let cols = rows.iter().map(Vec::len).chain(headers.iter().map(Vec::len)).max().unwrap_or(0);
    for r in rows.iter_mut() {
        r.resize(cols, String::new());
    }
    let headers = headers.map(|mut h| {
        h.resize(cols, String::new());
        h
    });
    Table { headers, rows, cols, truncated, delim }
}
