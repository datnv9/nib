use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    /// Existing file, canonical, guaranteed inside `base_dir`.
    Local(PathBuf),
    /// http/https URL (caller must confirm before opening).
    Remote(String),
}

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let h = (b[i + 1] as char).to_digit(16);
            let l = (b[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (h, l) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(r) = s.strip_prefix(r"\\?\") {
        if !r.starts_with("UNC\\") {
            return PathBuf::from(r);
        }
    }
    p
}

/// Resolve an image/link source found in a document located in `base_dir`.
/// Accepts relative paths and `file://` URLs only when the canonical result exists
/// and stays inside `base_dir`. http(s) is returned as `Remote`. Everything else
/// (other schemes, UNC, drive switches, `..` escapes, symlink escapes) gives None.
pub fn safe_local_path(base_dir: &Path, src: &str) -> Option<Resolved> {
    let s = src.trim();
    if s.is_empty() || s.contains('\0') {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(Resolved::Remote(s.to_string()));
    }
    let mut rel: &str = s;
    if lower.starts_with("file:") {
        let mut r = s[5..].strip_prefix("//")?;
        if !r.starts_with('/') {
            let p = r.find('/')?;
            if !r[..p].eq_ignore_ascii_case("localhost") {
                return None;
            }
            r = &r[p..];
        }
        rel = r;
        let b = rel.as_bytes();
        if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
            rel = &rel[1..];
        }
    } else if let Some(c) = s.find(':') {
        if c > 1 && s[..c].bytes().all(|x| x.is_ascii_alphanumeric() || matches!(x, b'+' | b'-' | b'.')) {
            return None; // data:, javascript:, ftp: ...
        }
    }
    let cut = rel.find(['?', '#']).unwrap_or(rel.len());
    let decoded = pct_decode(&rel[..cut]);
    if decoded.is_empty()
        || decoded.contains('\0')
        || decoded.starts_with("\\\\")
        || decoded.starts_with("//")
    {
        return None;
    }
    // A colon is only legal as a drive designator (also blocks NTFS alternate streams).
    if decoded.char_indices().any(|(i, c)| c == ':' && i != 1) {
        return None;
    }
    let p = Path::new(&decoded);
    let joined = if p.is_absolute() { p.to_path_buf() } else { base_dir.join(p) };
    let base = base_dir.canonicalize().ok()?;
    let target = joined.canonicalize().ok()?;
    if !target.starts_with(&base) {
        return None;
    }
    Some(Resolved::Local(strip_verbatim(target)))
}
