//! Minimal HTML entity decoder (numeric + common named).

const NAMED: &[(&str, char)] = &[
    ("amp", '&'), ("lt", '<'), ("gt", '>'), ("quot", '"'), ("apos", '\''),
    ("nbsp", '\u{a0}'), ("copy", '©'), ("reg", '®'), ("trade", '™'), ("hellip", '…'),
    ("mdash", '—'), ("ndash", '–'), ("lsquo", '‘'), ("rsquo", '’'), ("ldquo", '“'),
    ("rdquo", '”'), ("sbquo", '‚'), ("bdquo", '„'), ("laquo", '«'), ("raquo", '»'),
    ("lsaquo", '‹'), ("rsaquo", '›'), ("bull", '•'), ("middot", '·'), ("euro", '€'),
    ("pound", '£'), ("yen", '¥'), ("cent", '¢'), ("sect", '§'), ("para", '¶'),
    ("deg", '°'), ("plusmn", '±'), ("times", '×'), ("divide", '÷'), ("frac12", '½'),
    ("frac14", '¼'), ("frac34", '¾'), ("sup1", '¹'), ("sup2", '²'), ("sup3", '³'),
    ("micro", 'µ'), ("larr", '←'), ("rarr", '→'), ("uarr", '↑'), ("darr", '↓'),
    ("harr", '↔'), ("hearts", '♥'), ("infin", '∞'), ("ne", '≠'), ("le", '≤'),
    ("ge", '≥'), ("asymp", '≈'), ("minus", '−'), ("sum", '∑'), ("radic", '√'),
    ("check", '✓'), ("star", '☆'), ("dagger", '†'), ("Dagger", '‡'), ("permil", '‰'),
    ("prime", '′'), ("Prime", '″'), ("iexcl", '¡'), ("iquest", '¿'), ("shy", '\u{ad}'),
    ("ensp", '\u{2002}'), ("emsp", '\u{2003}'), ("thinsp", '\u{2009}'),
    ("zwj", '\u{200d}'), ("zwnj", '\u{200c}'), ("not", '¬'), ("curren", '¤'),
    ("brvbar", '¦'), ("uml", '¨'), ("ordf", 'ª'), ("ordm", 'º'), ("macr", '¯'),
    ("acute", '´'), ("cedil", '¸'), ("alpha", 'α'), ("beta", 'β'), ("gamma", 'γ'),
    ("delta", 'δ'), ("lambda", 'λ'), ("mu", 'μ'), ("pi", 'π'), ("sigma", 'σ'),
    ("omega", 'ω'), ("theta", 'θ'),
];

/// Lowercase accented letters; capitalised names are derived by uppercasing.
const ACCENT: &[(&str, char)] = &[
    ("agrave", 'à'), ("aacute", 'á'), ("acirc", 'â'), ("atilde", 'ã'), ("auml", 'ä'),
    ("aring", 'å'), ("aelig", 'æ'), ("ccedil", 'ç'), ("egrave", 'è'), ("eacute", 'é'),
    ("ecirc", 'ê'), ("euml", 'ë'), ("igrave", 'ì'), ("iacute", 'í'), ("icirc", 'î'),
    ("iuml", 'ï'), ("eth", 'ð'), ("ntilde", 'ñ'), ("ograve", 'ò'), ("oacute", 'ó'),
    ("ocirc", 'ô'), ("otilde", 'õ'), ("ouml", 'ö'), ("oslash", 'ø'), ("ugrave", 'ù'),
    ("uacute", 'ú'), ("ucirc", 'û'), ("uuml", 'ü'), ("yacute", 'ý'), ("thorn", 'þ'),
    ("yuml", 'ÿ'),
];

fn lookup(name: &str) -> Option<char> {
    if let Some(&(_, c)) = NAMED.iter().find(|(n, _)| *n == name) {
        return Some(c);
    }
    if let Some(&(_, c)) = ACCENT.iter().find(|(n, _)| *n == name) {
        return Some(c);
    }
    if name == "szlig" {
        return Some('ß');
    }
    let first = name.chars().next()?;
    if first.is_ascii_uppercase() {
        let lower = format!("{}{}", first.to_ascii_lowercase(), &name[1..]);
        if let Some(&(_, c)) = ACCENT.iter().find(|(n, _)| *n == lower) {
            let mut up = c.to_uppercase();
            let u = up.next()?;
            if up.next().is_none() {
                return Some(u);
            }
        }
    }
    None
}

/// `r` starts with '&'. Returns (char, bytes consumed).
fn entity(r: &str) -> Option<(char, usize)> {
    let b = r.as_bytes();
    if b.get(1) == Some(&b'#') {
        let (radix, mut j) = if matches!(b.get(2), Some(b'x') | Some(b'X')) { (16, 3) } else { (10, 2) };
        let start = j;
        let mut v: u32 = 0;
        while j < b.len() && j - start < 10 {
            let Some(d) = (b[j] as char).to_digit(radix) else { break };
            v = v.saturating_mul(radix).saturating_add(d);
            j += 1;
        }
        if j == start {
            return None;
        }
        if b.get(j) == Some(&b';') {
            j += 1;
        }
        let c = if v == 0 { '\u{fffd}' } else { char::from_u32(v).unwrap_or('\u{fffd}') };
        return Some((c, j));
    }
    let mut j = 1;
    while j < b.len() && j <= 10 && b[j].is_ascii_alphanumeric() {
        j += 1;
    }
    if j > 1 && b.get(j) == Some(&b';') {
        return lookup(&r[1..j]).map(|c| (c, j + 1));
    }
    None
}

pub fn decode(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        rest = &rest[p..];
        match entity(rest) {
            Some((c, len)) => {
                out.push(c);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}
