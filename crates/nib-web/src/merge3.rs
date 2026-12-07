//! Three-way conflict model shared by the desktop merge view (`crates/nib/src/merge.rs`) and the web conflict view
//! (`conflict.rs`): both read ours / base / theirs from index stages 2 / 1 / 3 with `git merge-file --diff3`, parse the
//! result with [`parse`] and write the chosen result with [`text`], so a conflict resolves the same way on both.

/// Marker width passed to merge-file (`--marker-size`): wide enough that markdown underlines are not mistaken for markers.
pub const MARK: usize = 11;

/// Object id of the empty blob (base of an add/add conflict).
pub const EMPTY_BLOB: &str = "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Choice {
    Unresolved,
    Ours,
    Theirs,
    Both,
    Base,
}

impl Choice {
    pub fn label(self) -> &'static str {
        match self {
            Choice::Unresolved => "Unresolved",
            Choice::Ours => "Ours",
            Choice::Theirs => "Theirs",
            Choice::Both => "Both",
            Choice::Base => "Base",
        }
    }

    /// The wire name used by the web view ("ours", "theirs", "both", "base").
    pub fn from_name(s: &str) -> Option<Choice> {
        match s {
            "ours" => Some(Choice::Ours),
            "theirs" => Some(Choice::Theirs),
            "both" => Some(Choice::Both),
            "base" => Some(Choice::Base),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Conflict {
    pub ours: Vec<String>,
    pub base: Vec<String>,
    pub theirs: Vec<String>,
    pub choice: Choice,
}

impl Conflict {
    /// Lines that replace the conflict for the current choice (Both = ours then theirs).
    pub fn result(&self) -> Vec<String> {
        match self.choice {
            Choice::Unresolved => vec![],
            Choice::Ours => self.ours.clone(),
            Choice::Theirs => self.theirs.clone(),
            Choice::Both => self.ours.iter().chain(self.theirs.iter()).cloned().collect(),
            Choice::Base => self.base.clone(),
        }
    }
}

/// A run of lines merged cleanly, or one conflict. Data lines keep their own terminator (`\n`, `\r\n`, or none on the
/// last line).
#[derive(Clone, Debug)]
pub enum Seg {
    Common(Vec<String>),
    Conflict(Conflict),
}

/// Line text without its terminator (for display).
pub fn disp(l: &str) -> String {
    let l = l.strip_suffix('\n').unwrap_or(l);
    l.strip_suffix('\r').unwrap_or(l).to_string()
}

/// Arguments for `git merge-file -p --diff3 --object-id` over the three blob specs (labels ours / base / theirs, which
/// [`parse`] expects). Exit code 0..=127 is the number of conflicts; anything else means binary or an error.
pub fn merge_file_args(ours: &str, base: &str, theirs: &str) -> Vec<String> {
    let mut v: Vec<String> = ["merge-file", "-p", "--diff3", "--object-id", "--marker-size"].iter().map(|s| s.to_string()).collect();
    v.push(MARK.to_string());
    for l in ["ours", "base", "theirs"] {
        v.push("-L".into());
        v.push(l.into());
    }
    v.extend([ours.to_string(), base.to_string(), theirs.to_string()]);
    v
}

/// Parses `git merge-file --diff3` output made with [`merge_file_args`] (strict state machine, exact markers with
/// our labels).
pub fn parse(text: &str) -> Vec<Seg> {
    let mut segs = vec![];
    let mut common: Vec<String> = vec![];
    let empty = || Conflict { ours: vec![], base: vec![], theirs: vec![], choice: Choice::Unresolved };
    let (open, base_m, mid, close) = (format!("{} ours", "<".repeat(MARK)), format!("{} base", "|".repeat(MARK)), "=".repeat(MARK), format!("{} theirs", ">".repeat(MARK)));
    let (mut part, mut c) = (0u8, empty());
    for line in text.split_inclusive('\n') {
        let l = line.strip_suffix('\n').unwrap_or(line);
        let l = l.strip_suffix('\r').unwrap_or(l);
        match part {
            0 if l == open => {
                if !common.is_empty() {
                    segs.push(Seg::Common(std::mem::take(&mut common)));
                }
                part = 1;
                c = empty();
            }
            0 => common.push(line.to_string()),
            1 if l == base_m => part = 2,
            2 if l == mid => part = 3,
            3 if l == close => {
                segs.push(Seg::Conflict(c.clone()));
                part = 0;
            }
            1 => c.ours.push(line.to_string()),
            2 => c.base.push(line.to_string()),
            _ => c.theirs.push(line.to_string()),
        }
    }
    if !common.is_empty() {
        segs.push(Seg::Common(common));
    }
    segs
}

/// Number of conflicts and how many are still unresolved.
pub fn counts(segs: &[Seg]) -> (usize, usize) {
    let all = segs.iter().filter(|s| matches!(s, Seg::Conflict(_))).count();
    let open = segs.iter().filter(|s| matches!(s, Seg::Conflict(c) if c.choice == Choice::Unresolved)).count();
    (all, open)
}

/// The merged file for the current choices; a line that lost its terminator (last line of a side that is no longer
/// last) gets `\r\n` when `crlf`, else `\n`.
pub fn text(segs: &[Seg], crlf: bool) -> String {
    let eol = if crlf { "\r\n" } else { "\n" };
    let mut all: Vec<String> = vec![];
    for s in segs {
        match s {
            Seg::Common(ls) => all.extend(ls.iter().cloned()),
            Seg::Conflict(c) => all.extend(c.result()),
        }
    }
    let n = all.len();
    let mut out = String::new();
    for (i, l) in all.iter().enumerate() {
        out.push_str(l);
        if i + 1 < n && !l.ends_with('\n') {
            out.push_str(eol);
        }
    }
    out
}

/// True when a line starts with a 7-character conflict marker (`<<<<<<< ` / `>>>>>>> `, or the bare marker).
pub fn has_markers(bytes: &[u8]) -> bool {
    bytes.split(|&b| b == b'\n').any(|l| {
        let l = l.strip_suffix(b"\r").unwrap_or(l);
        l.starts_with(b"<<<<<<< ") || l.starts_with(b">>>>>>> ") || l == b"<<<<<<<" || l == b">>>>>>>"
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> String {
        let (o, b, m, t) = ("<".repeat(MARK) + " ours", "|".repeat(MARK) + " base", "=".repeat(MARK), ">".repeat(MARK) + " theirs");
        format!("a\n{o}\nours\n{b}\nbase\n{m}\ntheirs\n{t}\nz\n")
    }

    #[test]
    fn parse_and_choose() {
        let mut segs = parse(&sample());
        assert_eq!(segs.len(), 3);
        assert_eq!(counts(&segs), (1, 1));
        if let Seg::Conflict(c) = &mut segs[1] {
            assert_eq!((c.ours.len(), c.base.len(), c.theirs.len()), (1, 1, 1));
            c.choice = Choice::Both;
        }
        assert_eq!(counts(&segs), (1, 0));
        assert_eq!(text(&segs, false), "a\nours\ntheirs\nz\n");
        assert_eq!(Choice::from_name("base"), Some(Choice::Base));
        assert_eq!(Choice::from_name("x"), None);
    }

    #[test]
    fn markers() {
        assert!(has_markers(b"x\n<<<<<<< HEAD\ny"));
        assert!(has_markers(b">>>>>>>\r\n"));
        assert!(!has_markers(b"x\n<<<<<<<< wide\n= ok\n"));
    }

    #[test]
    fn args() {
        let a = merge_file_args(":2:f", ":1:f", ":3:f");
        assert_eq!(a.last().map(String::as_str), Some(":3:f"));
        assert!(a.windows(2).any(|w| w[0] == "--marker-size" && w[1] == MARK.to_string()));
    }
}
