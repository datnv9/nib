//! Security primitives: path confinement, secret blocklist, constant-time compare,
//! Host/Origin checks, per-IP auth lockout. Pure functions where possible (unit-tested below).
use crate::sys;
use std::collections::HashMap;
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

/// Error carried to the HTTP layer: status + message.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiErr(pub u16, pub String);

impl ApiErr {
    pub fn new(code: u16, msg: impl Into<String>) -> Self {
        ApiErr(code, msg.into())
    }
}

// ---------------------------------------------------------------- constant time

/// Constant-time equality (time depends only on the longer length, not on where bytes differ).
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let n = a.len().max(b.len());
    let mut diff = (a.len() ^ b.len()) as u32;
    for i in 0..n {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= (x ^ y) as u32;
    }
    std::hint::black_box(diff) == 0
}

// ---------------------------------------------------------------- blocklist

/// Names (single path component, compared case-insensitively) that must never be exposed.
/// Directory names block everything below them (every component of a path is checked).
pub fn blocked_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let n = n.trim_end_matches(['.', ' ']);
    const PREFIXES: [&str; 11] = [".env", "id_rsa", "id_ed25519", "id_ecdsa", "id_dsa", "credentials", ".netrc", "_netrc", "kubeconfig", ".git-credentials", ".htpasswd"];
    if PREFIXES.iter().any(|p| n.starts_with(p)) {
        return true;
    }
    const EXACT: [&str; 13] = [".npmrc", ".pypirc", ".ssh", ".aws", ".gnupg", ".docker", ".kube", ".azure", ".pgpass", "secrets.json", "secret.json", ".vault-token", "terraform.tfvars"];
    if EXACT.contains(&n) || n == "terraform.tfvars.json" {
        return true;
    }
    [".pem", ".key", ".pfx", ".p12", ".kdbx", ".kdb", ".ppk", ".jks", ".keystore", ".tfstate", ".tfstate.backup", ".auto.tfvars"].iter().any(|e| n.ends_with(e))
}

pub fn is_git_name(name: &str) -> bool {
    name.trim_end_matches(['.', ' ']).eq_ignore_ascii_case(".git")
}

/// Two-component sensitive locations: `.config/gh`, `.config/gcloud`.
fn blocked_pair(parent: &str, child: &str) -> bool {
    let p = parent.to_ascii_lowercase();
    let c = child.to_ascii_lowercase();
    p.trim_end_matches(['.', ' ']) == ".config" && matches!(c.trim_end_matches(['.', ' ']), "gh" | "gcloud")
}

/// True when any component of a relative path hits the secrets blocklist, or is `.git`.
/// `.git` is blocked even with --allow-secrets-files (internals are only reachable via git endpoints).
pub fn blocked_rel(rel: &str, allow_secrets: bool) -> bool {
    let mut prev: Option<&str> = None;
    for c in rel.split(['/', '\\']) {
        if is_git_name(c) || (!allow_secrets && (blocked_name(c) || prev.map(|p| blocked_pair(p, c)).unwrap_or(false))) {
            return true;
        }
        prev = Some(c);
    }
    false
}

// ---------------------------------------------------------------- relative path syntax

fn reserved_device(c: &str) -> bool {
    let stem = c.split('.').next().unwrap_or("").trim_end_matches(' ').to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ((stem.starts_with("COM") || stem.starts_with("LPT")) && stem.len() == 4 && stem.as_bytes()[3].is_ascii_digit() && stem != "COM0" && stem != "LPT0")
        || stem == "COM\u{b9}" || stem == "COM\u{b2}" || stem == "COM\u{b3}"
}

/// Validate a client-supplied relative path (`/` separated). Returns its components.
/// Rejects: absolute, drive/UNC, `..`/`.`, backslashes, `:` (drive, ADS), NUL/control chars,
/// Windows-illegal characters, trailing dot/space, device names, empty components.
pub fn rel_components(rel: &str) -> Result<Vec<&str>, ApiErr> {
    let bad = |m: &str| Err(ApiErr::new(400, format!("invalid path: {m}")));
    if rel.is_empty() {
        return Ok(vec![]);
    }
    if rel.len() > 4096 {
        return bad("too long");
    }
    if rel.starts_with('/') {
        return bad("absolute");
    }
    let rel = rel.strip_suffix('/').unwrap_or(rel);
    let mut out = Vec::new();
    for c in rel.split('/') {
        if c.is_empty() {
            return bad("empty component");
        }
        if c == "." || c == ".." {
            return bad("dot component");
        }
        if c.chars().any(|ch| ch.is_control() || matches!(ch, '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')) {
            return bad("illegal character");
        }
        if c.ends_with('.') || c.ends_with(' ') {
            return bad("trailing dot or space");
        }
        if reserved_device(c) {
            return bad("reserved name");
        }
        out.push(c);
    }
    Ok(out)
}

/// A served root: canonical directory.
#[derive(Debug, Clone)]
pub struct Root {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
}

pub fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy().into_owned();
    if let Some(r) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{r}"));
    }
    if let Some(r) = s.strip_prefix(r"\\?\") {
        return PathBuf::from(r);
    }
    p
}

pub fn canonical(p: &Path) -> std::io::Result<PathBuf> {
    p.canonicalize().map(strip_verbatim)
}

pub fn rel_string(rel: &Path) -> String {
    rel.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// Resolve `rel` inside `root` to an existing canonical path, or fail.
/// Layers: syntax check -> blocklist on the requested names -> every existing component must not be a
/// symlink/junction/reparse point -> canonicalize -> must start_with(root) -> blocklist again on the
/// canonical names (catches 8.3 short names and case tricks).
pub fn resolve(root: &Root, rel: &str, allow_secrets: bool) -> Result<PathBuf, ApiErr> {
    let comps = rel_components(rel)?;
    if blocked_rel(&comps.join("/"), allow_secrets) {
        return Err(ApiErr::new(403, "path is blocked by the secrets policy"));
    }
    let mut cur = root.path.clone();
    for c in &comps {
        cur.push(c);
        let meta = std::fs::symlink_metadata(&cur).map_err(|_| ApiErr::new(404, "not found"))?;
        if sys::is_link(&meta) {
            return Err(ApiErr::new(403, "links are not followed"));
        }
    }
    let canon = canonical(&cur).map_err(|_| ApiErr::new(404, "not found"))?;
    let tail = canon.strip_prefix(&root.path).map_err(|_| ApiErr::new(403, "path escapes the root"))?;
    let tail_s = rel_string(tail);
    if blocked_rel(&tail_s, allow_secrets) {
        return Err(ApiErr::new(403, "path is blocked by the secrets policy"));
    }
    Ok(canon)
}

/// Open a regular file with the confinement checks, then re-verify after opening (shrinks the
/// check/use window: the opened path must still canonicalize to the same place).
pub fn open_file(root: &Root, rel: &str, allow_secrets: bool) -> Result<(std::fs::File, PathBuf), ApiErr> {
    let p = resolve(root, rel, allow_secrets)?;
    let f = std::fs::File::open(&p).map_err(|_| ApiErr::new(404, "cannot open"))?;
    let meta = f.metadata().map_err(|_| ApiErr::new(404, "cannot stat"))?;
    if !meta.is_file() {
        return Err(ApiErr::new(400, "not a regular file"));
    }
    // Post-open confinement: ask the OS where the *opened handle* really lives (GetFinalPathNameByHandleW
    // on Windows, /proc/self/fd on Linux), so a link swapped in after the checks cannot redirect us.
    // Where the OS offers no such query we fall back to re-canonicalising the path.
    let again = match sys::final_path(&f) {
        Some(fp) => strip_verbatim(fp),
        None => canonical(&p).map_err(|_| ApiErr::new(404, "not found"))?,
    };
    if !same_path(&again, &p) {
        return Err(ApiErr::new(403, "path changed while opening"));
    }
    if let Ok(t) = p.strip_prefix(&root.path) {
        if blocked_rel(&rel_string(t), allow_secrets) {
            return Err(ApiErr::new(403, "path is blocked by the secrets policy"));
        }
    }
    Ok((f, p))
}

/// Path equality as the file system sees it (case-insensitive on Windows and on macOS, whose default volumes are).
pub fn same_path(a: &Path, b: &Path) -> bool {
    if cfg!(any(windows, target_os = "macos")) {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    } else {
        a == b
    }
}

/// Relative display path (`/` separated) of a canonical path inside root.
pub fn rel_of(root: &Root, canon: &Path) -> Option<String> {
    canon.strip_prefix(&root.path).ok().map(rel_string)
}

// ---------------------------------------------------------------- host / origin

/// Split a Host header into (lowercase host without brackets, optional port).
pub fn split_host(h: &str) -> Option<(String, Option<u16>)> {
    let h = h.trim();
    if h.is_empty() || h.len() > 255 || h.chars().any(|c| c.is_control() || c.is_whitespace() || matches!(c, '/' | '\\' | '@' | '?' | '#')) {
        return None;
    }
    if let Some(r) = h.strip_prefix('[') {
        let end = r.find(']')?;
        let host = r[..end].to_ascii_lowercase();
        let rest = &r[end + 1..];
        let port = if rest.is_empty() { None } else { Some(rest.strip_prefix(':')?.parse::<u16>().ok()?) };
        return Some((host, port));
    }
    match h.rsplit_once(':') {
        Some((host, p)) => {
            if host.contains(':') || host.is_empty() {
                return None;
            }
            Some((host.to_ascii_lowercase(), Some(p.parse::<u16>().ok()?)))
        }
        None => Some((h.to_ascii_lowercase(), None)),
    }
}

/// Anti DNS-rebinding: the Host must be on the allow-list, and a port, if present, must be ours.
pub fn host_allowed(host_header: Option<&str>, allowed: &[String], port: u16) -> bool {
    let Some(h) = host_header else { return false };
    let Some((host, p)) = split_host(h) else { return false };
    if let Some(p) = p {
        if p != port {
            return false;
        }
    }
    allowed.iter().any(|a| a.eq_ignore_ascii_case(&host))
}

/// For state-changing requests: Origin must equal the Host header (scheme http), or be absent.
/// Returns Ok(true) when Origin was present and matched, Ok(false) when absent, Err when mismatching.
pub fn origin_check(origin: Option<&str>, host_header: &str) -> Result<bool, ()> {
    let Some(o) = origin else { return Ok(false) };
    let o = o.trim();
    let rest = o.strip_prefix("http://").ok_or(())?;
    if rest.contains('/') || rest.contains('@') {
        return Err(());
    }
    if rest.eq_ignore_ascii_case(host_header.trim()) {
        Ok(true)
    } else {
        Err(())
    }
}

// ---------------------------------------------------------------- lockout

/// Identity used for per-client limits: IPv4 as is, IPv4-mapped IPv6 as IPv4, other IPv6 grouped by /64
/// (a single host controls a whole /64, so per-address counting would be trivially bypassed).
pub fn ip_key(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => {
                let mut o = v6.octets();
                for b in &mut o[8..] {
                    *b = 0;
                }
                IpAddr::V6(o.into())
            }
        },
    }
}

struct LockEntry {
    failures: u32,
    locked_until: Instant,
    last_seen: Instant,
}

/// Per-client failed-auth tracking: 10 free failures, then exponential lockout (1 s doubling, max 15 min).
/// The map is bounded: stale entries are dropped by age, and when still full the least recently seen
/// entry is evicted (never "forget everyone", which would let an attacker reset locked-out clients).
pub struct Lockout {
    map: HashMap<IpAddr, LockEntry>,
}

const FREE_FAILURES: u32 = 10;
pub const MAX_ENTRIES: usize = 4096;
const STALE_AFTER: Duration = Duration::from_secs(3600);

impl Lockout {
    pub fn new() -> Self {
        Lockout { map: HashMap::new() }
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Some(remaining) when this client is currently locked out.
    pub fn locked(&self, ip: IpAddr, now: Instant) -> Option<Duration> {
        let e = self.map.get(&ip_key(ip))?;
        e.locked_until.checked_duration_since(now).filter(|d| !d.is_zero())
    }

    pub fn fail(&mut self, ip: IpAddr, now: Instant) {
        let key = ip_key(ip);
        if self.map.len() >= MAX_ENTRIES && !self.map.contains_key(&key) {
            self.map.retain(|_, e| e.locked_until > now || now.saturating_duration_since(e.last_seen) < STALE_AFTER);
            if self.map.len() >= MAX_ENTRIES {
                // prefer evicting clients that are not currently locked out; oldest activity first
                let victim = self.map.iter().min_by_key(|(_, e)| (e.locked_until > now, e.last_seen)).map(|(k, _)| *k);
                if let Some(oldest) = victim {
                    self.map.remove(&oldest);
                }
            }
        }
        let e = self.map.entry(key).or_insert(LockEntry { failures: 0, locked_until: now, last_seen: now });
        e.last_seen = now;
        e.failures = e.failures.saturating_add(1);
        if e.failures >= FREE_FAILURES {
            let exp = (e.failures - FREE_FAILURES).min(10);
            let secs = (1u64 << exp).min(900);
            e.locked_until = now + Duration::from_secs(secs);
        }
    }

    pub fn ok(&mut self, ip: IpAddr) {
        self.map.remove(&ip_key(ip));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mkroot(dir: &Path) -> Root {
        Root { id: "r0".into(), name: "t".into(), path: canonical(dir).unwrap() }
    }

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("nibweb-sec-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn ct_eq_works() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"abcd"));
        assert!(!ct_eq(b"", b"a"));
        assert!(ct_eq(b"", b""));
    }

    #[test]
    fn blocklist() {
        for n in [".env", ".ENV.local", "a.pem", "x.KEY", "k.pfx", "k.p12", "id_rsa", "id_rsa.pub", "id_ed25519", "db.kdbx", ".npmrc", ".netrc", "credentials", "credentials.json", ".ssh", ".aws", ".gnupg", "id_rsa."] {
            assert!(blocked_name(n), "{n}");
        }
        for n in ["main.rs", "environment.md", "keys.txt", "pem.rs", "readme"] {
            assert!(!blocked_name(n), "{n}");
        }
        assert!(blocked_rel("a/.ssh/config", false));
        assert!(blocked_rel(".git/config", true));
        assert!(blocked_rel("a/.GIT/x", true));
        assert!(blocked_rel("a/.env", false));
        assert!(!blocked_rel("a/.env", true));
        assert!(!blocked_rel("src/lib.rs", false));
    }

    #[test]
    fn blocklist_extended() {
        for n in [
            ".git-credentials", ".docker", ".DOCKER", ".kube", ".azure", "prod.tfstate", "x.TFSTATE.backup", ".pgpass", "secrets.json", "Secret.JSON", ".netrc.bak", "_netrc", "a.keystore", "a.jks", ".vault-token", "terraform.tfvars", "prod.auto.tfvars", "old.kdb", "id_dsa", "id_dsa.pub", "id_ecdsa", "id_ecdsa.pub", "kubeconfig", "kubeconfig.yaml", ".htpasswd", "credentials.json",
        ] {
            assert!(blocked_name(n), "{n}");
        }
        for n in ["secrets.md", "my.tfstate.md", "gh", "config", "docker", "kubernetes.md", "terraform.tf", "notes.gpg", "dsa.txt"] {
            assert!(!blocked_name(n), "{n}");
        }
        for p in [".config/gh/hosts.yml", "home/.CONFIG/GCLOUD/creds", ".config/gh", "a/.docker/config.json", "x/.kube/config", "a/.azure/tokens"] {
            assert!(blocked_rel(p, false), "{p}");
            assert!(!blocked_rel(p, true) || p.contains(".git/"), "{p}");
        }
        for p in [".config/other/x", "gh/x", "config/gh/x", "a/.config", "src/.configgh"] {
            assert!(!blocked_rel(p, false), "{p}");
        }
    }

    #[test]
    fn rel_syntax() {
        for bad in ["/etc", "..", "a/../b", "a/./b", "a//b", "a\\b", "C:/x", "a:b", "a/b:stream", "a/b::$DATA", "\\\\srv\\share", "a/CON", "nul.txt", "a/com1.log", "LPT9", "a/b.", "a/b ", "a/\0b", "a/b*", "a/<b>", "//x"] {
            assert!(rel_components(bad).is_err(), "{bad:?}");
        }
        assert_eq!(rel_components("").unwrap(), Vec::<&str>::new());
        assert_eq!(rel_components("a/b/c.txt").unwrap(), vec!["a", "b", "c.txt"]);
        assert_eq!(rel_components("a/b/").unwrap(), vec!["a", "b"]);
        assert!(rel_components("com10").is_ok());
        assert!(rel_components("console").is_ok());
    }

    #[test]
    fn resolve_confinement() {
        let d = tmp("resolve");
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join("sub/a.txt"), "x").unwrap();
        std::fs::write(d.join(".env"), "SECRET=1").unwrap();
        std::fs::create_dir_all(d.join(".git")).unwrap();
        std::fs::write(d.join(".git/config"), "x").unwrap();
        let outside = tmp("resolve-out");
        std::fs::write(outside.join("o.txt"), "outside").unwrap();
        let r = mkroot(&d);
        assert!(resolve(&r, "sub/a.txt", false).is_ok());
        assert!(resolve(&r, "", false).is_ok());
        assert_eq!(resolve(&r, "sub/missing", false).unwrap_err().0, 404);
        assert_eq!(resolve(&r, ".env", false).unwrap_err().0, 403);
        assert!(resolve(&r, ".env", true).is_ok());
        assert_eq!(resolve(&r, ".git/config", true).unwrap_err().0, 403);
        assert_eq!(resolve(&r, "../x", false).unwrap_err().0, 400);
        assert_eq!(resolve(&r, "sub\\a.txt", false).unwrap_err().0, 400);
        assert_eq!(resolve(&r, "sub/a.txt::$DATA", false).unwrap_err().0, 400);
        assert_eq!(resolve(&r, "//server/share/x", false).unwrap_err().0, 400);
        // junction / symlink pointing outside must be refused
        #[cfg(windows)]
        {
            let link = d.join("jx");
            let st = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(&outside).output();
            if st.map(|o| o.status.success()).unwrap_or(false) {
                assert_eq!(resolve(&r, "jx/o.txt", false).unwrap_err().0, 403);
                assert_eq!(resolve(&r, "jx", false).unwrap_err().0, 403);
            } else {
                eprintln!("junction creation unavailable; skipped");
            }
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, d.join("jx")).unwrap();
            assert_eq!(resolve(&r, "jx/o.txt", false).unwrap_err().0, 403);
        }
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn host_and_origin() {
        let allowed: Vec<String> = vec!["127.0.0.1".into(), "localhost".into(), "::1".into(), "box.tail.ts.net".into()];
        assert!(host_allowed(Some("127.0.0.1:8080"), &allowed, 8080));
        assert!(host_allowed(Some("LOCALHOST:8080"), &allowed, 8080));
        assert!(host_allowed(Some("[::1]:8080"), &allowed, 8080));
        assert!(host_allowed(Some("box.tail.ts.net:8080"), &allowed, 8080));
        assert!(!host_allowed(Some("127.0.0.1:9"), &allowed, 8080));
        assert!(!host_allowed(Some("evil.com:8080"), &allowed, 8080));
        assert!(!host_allowed(Some("evil.com"), &allowed, 8080));
        assert!(!host_allowed(Some("127.0.0.1.evil.com:8080"), &allowed, 8080));
        assert!(!host_allowed(Some("127.0.0.1@evil.com"), &allowed, 8080));
        assert!(!host_allowed(None, &allowed, 8080));
        assert!(!host_allowed(Some(""), &allowed, 8080));
        assert_eq!(origin_check(None, "127.0.0.1:1"), Ok(false));
        assert_eq!(origin_check(Some("http://127.0.0.1:1"), "127.0.0.1:1"), Ok(true));
        assert_eq!(origin_check(Some("http://evil.com"), "127.0.0.1:1"), Err(()));
        assert_eq!(origin_check(Some("null"), "127.0.0.1:1"), Err(()));
        assert_eq!(origin_check(Some("https://127.0.0.1:1"), "127.0.0.1:1"), Err(()));
        assert_eq!(origin_check(Some("http://127.0.0.1:1/x"), "127.0.0.1:1"), Err(()));
    }

    #[test]
    fn lockout_eviction_is_bounded_and_not_clear_all() {
        let mut l = Lockout::new();
        let t0 = Instant::now();
        let locked: IpAddr = "10.9.9.9".parse().unwrap();
        for _ in 0..20 {
            l.fail(locked, t0);
        }
        assert!(l.locked(locked, t0).is_some());
        // flood with distinct clients that were seen later than `locked`
        for i in 0..(MAX_ENTRIES as u32 + 500) {
            let ip = IpAddr::from([172, 16, (i >> 8) as u8, (i & 255) as u8]);
            l.fail(ip, t0 + Duration::from_millis(1 + i as u64));
        }
        assert!(l.len() <= MAX_ENTRIES, "{}", l.len());
        // the oldest idle entry (a free-failure one) was evicted, not everyone: recent clients stay tracked
        let recent = IpAddr::from([172, 16, ((MAX_ENTRIES as u32 + 499) >> 8) as u8, ((MAX_ENTRIES as u32 + 499) & 255) as u8]);
        assert!(l.map.contains_key(&recent));
        assert!(l.len() > MAX_ENTRIES / 2, "no clear-all");
        // a locked-out client stays locked while its lock is live, even though it is the least recently seen
        assert!(l.locked(locked, t0).is_some());
    }

    #[test]
    fn ipv6_groups_by_64_and_mapped_v4() {
        let a: IpAddr = "2001:db8:1:2:aaaa::1".parse().unwrap();
        let b: IpAddr = "2001:db8:1:2:bbbb::2".parse().unwrap();
        let c: IpAddr = "2001:db8:1:3::1".parse().unwrap();
        assert_eq!(ip_key(a), ip_key(b));
        assert_ne!(ip_key(a), ip_key(c));
        assert_eq!(ip_key("::ffff:10.1.2.3".parse().unwrap()), "10.1.2.3".parse::<IpAddr>().unwrap());
        let mut l = Lockout::new();
        let t = Instant::now();
        for i in 0..10 {
            l.fail(if i % 2 == 0 { a } else { b }, t);
        }
        assert!(l.locked(a, t).is_some() && l.locked(b, t).is_some());
        assert!(l.locked(c, t).is_none());
    }

    #[test]
    fn lockout_escalates() {
        let mut l = Lockout::new();
        let ip: IpAddr = "10.0.0.1".parse().unwrap();
        let t = Instant::now();
        for _ in 0..9 {
            l.fail(ip, t);
        }
        assert!(l.locked(ip, t).is_none());
        l.fail(ip, t);
        let d1 = l.locked(ip, t).unwrap();
        l.fail(ip, t);
        let d2 = l.locked(ip, t).unwrap();
        assert!(d2 > d1);
        assert!(l.locked(ip, t + Duration::from_secs(3600)).is_none());
        l.ok(ip);
        assert!(l.locked(ip, t).is_none());
        let other: IpAddr = "10.0.0.2".parse().unwrap();
        assert!(l.locked(other, t).is_none());
    }
}
