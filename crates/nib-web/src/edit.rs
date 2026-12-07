//! Write mode: on by default for loopback and Tailscale servers (`--read-only` turns it off; `--lan` / other
//! addresses never have it). Every write needs, in this order: write mode enabled -> a browser session
//! (cookie, never the bearer token) -> JSON content type -> the per-session CSRF token -> the session armed
//! with the ARM CODE (a second factor that only exists on the server's console and in an owner-only state
//! file, never in any HTTP response; 15 min sliding / 60 min hard cap from the first arm, memory only;
//! servers started with `--tailscale` skip it for the owner's own devices: see [`Edit::no_arm`])
//! -> the per-session and global rate limits (counted once the body parsed).
//! Hunk patches are rebuilt on the server from the current diff (index + hash); client patch text is never
//! applied. Every write is appended (no content, JSON lines) to `audit.log` in the state directory before it runs.
use crate::api::{git_run, git_slot, git_top, ok, root_by_id, DIFF_FLAGS};
use crate::gitx::{self, DIFF_CAP};
use crate::http::{Request, Response};
use crate::sec::{self, ApiErr, Root};
use crate::server::{AuthKind, State};
use crate::sys;
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{Read, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

type R = Result<Response, ApiErr>;

/// Armed state expires after this long without a write (sliding) ...
pub const ARM_IDLE: Duration = Duration::from_secs(15 * 60);
/// ... and in any case this long after the FIRST arm of the browser session (re-arming does not reset it).
pub const ARM_CAP: Duration = Duration::from_secs(60 * 60);
/// `--tailscale` servers: a browser session that opened the link from one of the server owner's own devices may write
/// without the arm code until this long without a write ...
pub const TRUST_IDLE: Duration = Duration::from_secs(30 * 60);
/// ... and at most this long after the link was opened (then: open the link again, or use the arm code).
pub const TRUST_CAP: Duration = Duration::from_secs(8 * 3600);
/// Writes per minute per session / across all sessions; arm + disarm per minute per session.
pub const RATE_MAX: usize = 30;
pub const GLOBAL_RATE_MAX: usize = 120;
pub const ARM_RATE_MAX: usize = 10;
const RATE_WINDOW_MS: u64 = 60_000;
/// Wrong arm codes: per session -> lockout; across all sessions -> global lockout.
pub const SESS_FAIL_MAX: u32 = 5;
pub const SESS_LOCK: Duration = Duration::from_secs(5 * 60);
pub const GLOBAL_FAIL_MAX: usize = 20;
pub const GLOBAL_LOCK: Duration = Duration::from_secs(15 * 60);
const FAIL_AUDIT_MAX: usize = 10;
const MAX_SESSIONS: usize = 512;
const SESS_KEEP_MS: u64 = 30 * 60_000;
/// Largest file the web editor opens (JSON escaping can double it; the request cap is 2 MB).
pub const EDIT_MAX: u64 = 1024 * 1024;
/// Hard limit for writing (or staging) a file, whatever the request size.
pub const SAVE_HARD_MAX: u64 = 5 * 1024 * 1024;
pub const MESSAGE_MAX: usize = 5000;
const MAX_PATHS: usize = 500;
/// Unambiguous (no 0/O, 1/I/L) 32 symbol alphabet: 8 symbols = 40 bits.
const ARM_ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// Write mode is allowed on loopback and Tailscale addresses only (100.64.0.0/10, fd7a:115c:a1e0::/48).
/// NOTE: the whole CGNAT range is accepted (any other CGNAT / VPN network matches too); `--tailscale`
/// takes the address from `tailscale ip` and is the verified way.
pub fn bind_allows_edit(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let o = v.octets();
            v.is_loopback() || (o[0] == 100 && (o[1] & 0xC0) == 0x40)
        }
        IpAddr::V6(v) => {
            if let Some(v4) = v.to_ipv4_mapped() {
                return bind_allows_edit(IpAddr::V4(v4));
            }
            let s = v.segments();
            v.is_loopback() || (s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0)
        }
    }
}

/// True for the Tailscale ranges that are not loopback (used for the CLI warning).
pub fn is_tailnet_range(ip: IpAddr) -> bool {
    bind_allows_edit(ip) && match ip {
        IpAddr::V4(v) => !v.is_loopback(),
        IpAddr::V6(v) => !v.is_loopback() && v.to_ipv4_mapped().map(|m| !m.is_loopback()).unwrap_or(true),
    }
}

/// File (owner-only) in the state directory that holds the arm code of the server on `port`.
pub fn code_file(dir: &Path, port: u16) -> PathBuf {
    dir.join(format!("arm-code-{port}.txt"))
}

/// A session opened from one of the owner's own Tailscale devices (see [`Edit::trust_new_session`]).
struct Trust {
    /// Address that swapped the link token for the cookie; the trust holds for requests from it only.
    ip: IpAddr,
    at: u64,
    last: u64,
}

struct Sess {
    csrf: String,
    trust: Option<Trust>,
    armed_at: Option<u64>,
    /// First arm of this session (the hard cap counts from here).
    first_arm: Option<u64>,
    /// Last accepted write (sliding idle window).
    last: u64,
    /// Last time the session was looked at (purging).
    seen: u64,
    writes: VecDeque<u64>,
    arm_ops: VecDeque<u64>,
    fails: u32,
    lock_until: u64,
}

impl Sess {
    fn new(csrf: String, now: u64) -> Sess {
        Sess { csrf, trust: None, armed_at: None, first_arm: None, last: now, seen: now, writes: VecDeque::new(), arm_ops: VecDeque::new(), fails: 0, lock_until: 0 }
    }
}

#[derive(Default)]
struct Inner {
    sess: HashMap<String, Sess>,
    global_writes: VecDeque<u64>,
    global_fails: VecDeque<u64>,
    global_lock_until: u64,
    /// At most one armed session at a time: arming another disarms this one.
    armed_sid: Option<String>,
    fail_audits: VecDeque<u64>,
}

/// Is this peer one of the server owner's own devices? (`--tailscale` servers; tests inject their own.)
pub type OwnerCheck = std::sync::Arc<dyn Fn(IpAddr) -> bool + Send + Sync>;

pub struct Edit {
    pub enabled: bool,
    /// `--tailscale` servers: a browser session that swapped the link token for its cookie from one of the owner's
    /// own devices ([`tailnet_owner_device`]: same Tailscale user, not tagged, not shared in) may write without the
    /// arm code, from that address only, for [`TRUST_IDLE`] without a write / [`TRUST_CAP`] at most. Any other
    /// session needs the arm code. The cookie session, CSRF, rate limits and the audit log always apply.
    pub no_arm: bool,
    owner: OwnerCheck,
    audit: Option<Mutex<File>>,
    base: Instant,
    offset_ms: AtomicU64,
    /// The arm code, 8 symbols of [`ARM_ALPHABET`] (memory + owner-only file + console; never HTTP).
    code: String,
    code_path: Mutex<Option<PathBuf>>,
    inner: Mutex<Inner>,
}

fn new_arm_code() -> Result<String, String> {
    let mut b = [0u8; 8];
    sys::os_random(&mut b)?;
    Ok(b.iter().map(|x| ARM_ALPHABET[(*x & 31) as usize] as char).collect())
}

/// Canonical form of what a human typed: upper case, no dashes / spaces.
fn norm_code(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace() && *c != '-').flat_map(|c| c.to_uppercase()).collect()
}

impl Edit {
    pub fn new(enabled: bool, state_dir: Option<&Path>) -> Result<Edit, String> {
        Edit::with_arm(enabled, false, state_dir)
    }

    /// Like [`Edit::new`]; `no_arm` drops the arm code (see [`Edit::no_arm`]).
    pub fn with_arm(enabled: bool, no_arm: bool, state_dir: Option<&Path>) -> Result<Edit, String> {
        let no_arm = enabled && no_arm;
        let audit = if enabled {
            let dir = state_dir.ok_or("write mode needs a state directory for the audit log")?;
            std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
            let p = dir.join("audit.log");
            let f = std::fs::OpenOptions::new().create(true).append(true).open(&p).map_err(|e| format!("cannot open audit log {}: {e}", p.display()))?;
            Some(Mutex::new(f))
        } else {
            None
        };
        let code = if enabled { new_arm_code()? } else { String::new() };
        let owner: OwnerCheck = if no_arm { std::sync::Arc::new(tailnet_owner_device) } else { std::sync::Arc::new(|_| false) };
        Ok(Edit { enabled, no_arm, owner, audit, base: Instant::now(), offset_ms: AtomicU64::new(0), code, code_path: Mutex::new(None), inner: Mutex::new(Inner::default()) })
    }

    /// Replace the owner-device check (tests; the server uses [`tailnet_owner_device`]).
    pub fn set_owner_check(&mut self, f: OwnerCheck) {
        self.owner = f;
    }

    /// Called when a browser swaps the link token for a session cookie. On a `--tailscale` server whose peer is one of
    /// the owner's own devices, the session may write without the arm code (from `ip` only). Returns whether it did.
    pub fn trust_new_session(&self, sid: &str, ip: IpAddr) -> bool {
        if !self.enabled || !self.no_arm || !(self.owner)(ip) {
            return false;
        }
        let now = self.now_ms();
        {
            let Ok(mut m) = self.lock() else { return false };
            if Edit::ensure(&mut m, sid, now).is_err() {
                return false;
            }
            match m.sess.get_mut(sid) {
                Some(s) => s.trust = Some(Trust { ip, at: now, last: now }),
                None => return false,
            }
        }
        let _ = self.audit_json(json!({ "ip": ip.to_string(), "op": "trust-owner-device" }));
        true
    }

    /// The arm code as shown to the person at the console ("XXXX-XXXX"). Rust API only; no endpoint returns it.
    pub fn arm_code(&self) -> String {
        if self.code.len() == 8 {
            format!("{}-{}", &self.code[..4], &self.code[4..])
        } else {
            String::new()
        }
    }

    /// Write the code to `<dir>/arm-code-<port>.txt`, readable by the current user only (same mechanism as the
    /// token state file: create empty, restrict the ACL, then write; fail closed).
    pub fn publish_code(&self, dir: &Path, port: u16) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        let p = code_file(dir, port);
        let wfail = |e: String| format!("cannot write arm code file {}: {e}", p.display());
        std::fs::write(&p, b"").map_err(|e| wfail(e.to_string()))?;
        if let Err(e) = sys::restrict_to_current_user(&p) {
            let _ = std::fs::remove_file(&p);
            return Err(wfail(format!("cannot restrict permissions: {e}")));
        }
        std::fs::write(&p, format!("{}\n", self.arm_code())).map_err(|e| wfail(e.to_string()))?;
        if let Ok(mut g) = self.code_path.lock() {
            *g = Some(p);
        }
        Ok(())
    }

    /// Delete the code file (server stopped).
    pub fn remove_code_file(&self) {
        if let Some(p) = self.code_path.lock().ok().and_then(|g| g.clone()) {
            let _ = std::fs::remove_file(p);
        }
    }

    /// Milliseconds on the write-mode clock (monotonic, plus whatever [`Edit::advance_clock`] added).
    pub fn now_ms(&self) -> u64 {
        self.base.elapsed().as_millis() as u64 + self.offset_ms.load(Ordering::Relaxed)
    }

    /// Move the write-mode clock forward (arm-expiry tests; nothing in the server calls it).
    pub fn advance_clock(&self, d: Duration) {
        self.offset_ms.fetch_add(d.as_millis() as u64, Ordering::Relaxed);
    }

    fn lock(&self) -> Result<MutexGuard<'_, Inner>, ApiErr> {
        self.inner.lock().map_err(|_| ApiErr::new(500, "state poisoned"))
    }

    /// Make sure the session exists (purging old entries when the table is full) and mark it seen.
    fn ensure(m: &mut Inner, sid: &str, now: u64) -> Result<(), ApiErr> {
        if !m.sess.contains_key(sid) {
            if m.sess.len() >= MAX_SESSIONS {
                // expired arms are disarmed; sessions nobody looked at for 30 min and that are not armed go away
                m.sess.retain(|_, s| Edit::remaining(s, now).is_some() || Edit::trust_alive(s, now) || now.saturating_sub(s.seen) < SESS_KEEP_MS);
                if m.sess.len() >= MAX_SESSIONS {
                    let oldest = m.sess.iter().filter(|(_, s)| Edit::remaining(s, now).is_none() && !Edit::trust_alive(s, now)).min_by_key(|(_, s)| s.seen).map(|(k, _)| k.clone());
                    match oldest {
                        Some(k) => {
                            m.sess.remove(&k);
                        }
                        None => return Err(ApiErr::new(503, "too many sessions")),
                    }
                }
                if let Some(a) = m.armed_sid.clone() {
                    if !m.sess.contains_key(&a) {
                        m.armed_sid = None;
                    }
                }
            }
            let csrf = sys::random_hex(16).map_err(|e| ApiErr::new(500, e))?;
            m.sess.insert(sid.to_string(), Sess::new(csrf, now));
        }
        if let Some(s) = m.sess.get_mut(sid) {
            s.seen = now;
        }
        Ok(())
    }

    fn with_sess<T>(&self, sid: &str, f: impl FnOnce(&mut Sess, u64) -> T) -> Result<T, ApiErr> {
        let now = self.now_ms();
        let mut m = self.lock()?;
        Edit::ensure(&mut m, sid, now)?;
        let s = m.sess.get_mut(sid).ok_or_else(|| ApiErr::new(500, "state"))?;
        Ok(f(s, now))
    }

    /// Milliseconds left while armed (None when not armed or expired).
    fn remaining(s: &Sess, now: u64) -> Option<u64> {
        let a = s.armed_at?;
        let first = s.first_arm.unwrap_or(a);
        let idle = (ARM_IDLE.as_millis() as u64).checked_sub(now.saturating_sub(s.last))?;
        let cap = (ARM_CAP.as_millis() as u64).checked_sub(now.saturating_sub(first))?;
        let r = idle.min(cap);
        if r == 0 {
            None
        } else {
            Some(r)
        }
    }

    /// Milliseconds left of an owner-device session, for a request from `ip` (None: no trust, other address, expired).
    fn trust_left(s: &Sess, ip: IpAddr, now: u64) -> Option<u64> {
        let t = s.trust.as_ref()?;
        if t.ip != ip {
            return None;
        }
        let idle = (TRUST_IDLE.as_millis() as u64).checked_sub(now.saturating_sub(t.last))?;
        let cap = (TRUST_CAP.as_millis() as u64).checked_sub(now.saturating_sub(t.at))?;
        Some(idle.min(cap)).filter(|r| *r > 0)
    }

    fn trust_alive(s: &Sess, now: u64) -> bool {
        s.trust.as_ref().map(|t| Edit::trust_left(s, t.ip, now).is_some()).unwrap_or(false)
    }

    /// May this session write now (owner device from its own address, or armed with the code)? Clears an expired arm.
    fn may_write(&self, s: &mut Sess, ip: IpAddr, now: u64) -> Result<(), ApiErr> {
        if Edit::trust_left(s, ip, now).is_some() {
            return Ok(());
        }
        if Edit::remaining(s, now).is_some() {
            return Ok(());
        }
        s.armed_at = None;
        Err(ApiErr::new(403, if self.no_arm && s.trust.is_some() {
            "the no-code edit time of this browser session is over (30 min idle / 8 h max): open the link again, or arm with the code"
        } else {
            "editing is not enabled in this browser session (arm it first)"
        }))
    }

    /// Append one JSON line `{"ts":..,"ip":..,"op":..,...}`; every field is JSON-escaped, and the characters JSON
    /// leaves alone but terminals / editors treat specially (DEL, C1, bidi controls, U+2028/2029) are escaped too.
    fn audit_json(&self, fields: Value) -> Result<(), ApiErr> {
        let Some(f) = &self.audit else { return Err(ApiErr::new(500, "audit log unavailable")) };
        let mut obj = serde_json::Map::new();
        obj.insert("ts".into(), json!(sys::now_secs()));
        if let Value::Object(o) = fields {
            for (k, v) in o {
                obj.insert(k, v);
            }
        }
        let line = escape_special(&Value::Object(obj).to_string());
        let mut f = f.lock().map_err(|_| ApiErr::new(500, "audit log unavailable"))?;
        writeln!(f, "{line}").map_err(|_| ApiErr::new(500, "audit log is not writable; refusing to write"))?;
        let _ = f.flush();
        Ok(())
    }

    /// Failed arm attempts are audited, but at most [`FAIL_AUDIT_MAX`] lines a minute (an attacker cannot fill the disk).
    fn audit_failure(&self, ip: &str, what: &str) {
        let now = self.now_ms();
        let allowed = match self.lock() {
            Ok(mut m) => {
                m.fail_audits.retain(|t| now.saturating_sub(*t) < RATE_WINDOW_MS);
                if m.fail_audits.len() < FAIL_AUDIT_MAX {
                    m.fail_audits.push_back(now);
                    true
                } else {
                    false
                }
            }
            Err(_) => false,
        };
        if allowed {
            let _ = self.audit_json(json!({ "ip": ip, "op": what }));
        }
    }

    /// Per-request quota and bookkeeping once the body is known to be valid.
    fn charge(&self, sid: &str, op: &str, ip: IpAddr) -> Result<(), ApiErr> {
        let now = self.now_ms();
        let mut m = self.lock()?;
        Edit::ensure(&mut m, sid, now)?;
        let Inner { sess, global_writes, .. } = &mut *m;
        let s = sess.get_mut(sid).ok_or_else(|| ApiErr::new(500, "state"))?;
        if op == "arm" || op == "disarm" {
            s.arm_ops.retain(|t| now.saturating_sub(*t) < RATE_WINDOW_MS);
            if s.arm_ops.len() >= ARM_RATE_MAX {
                return Err(ApiErr::new(429, "too many arm/disarm requests, slow down"));
            }
            s.arm_ops.push_back(now);
            return Ok(());
        }
        self.may_write(s, ip, now)?;
        s.writes.retain(|t| now.saturating_sub(*t) < RATE_WINDOW_MS);
        global_writes.retain(|t| now.saturating_sub(*t) < RATE_WINDOW_MS);
        if s.writes.len() >= RATE_MAX || global_writes.len() >= GLOBAL_RATE_MAX {
            return Err(ApiErr::new(429, "too many write requests, slow down"));
        }
        s.writes.push_back(now);
        global_writes.push_back(now);
        Ok(())
    }

    /// The sliding idle window moves only after a valid operation went through.
    fn slide(&self, sid: &str, ip: IpAddr) {
        let now = self.now_ms();
        if let Ok(mut m) = self.lock() {
            if let Some(s) = m.sess.get_mut(sid) {
                if Edit::remaining(s, now).is_some() {
                    s.last = now;
                }
                if Edit::trust_left(s, ip, now).is_some() {
                    if let Some(t) = s.trust.as_mut() {
                        t.last = now;
                    }
                }
            }
        }
    }

    /// Check lockouts, the arm rate and the code. Does not arm (the caller audits first, then calls `apply_arm`).
    fn verify_code(&self, sid: &str, given: &str) -> Result<(), ArmFail> {
        let now = self.now_ms();
        let mut m = self.lock().map_err(ArmFail::Plain)?;
        Edit::ensure(&mut m, sid, now).map_err(ArmFail::Plain)?;
        let Inner { sess, global_fails, global_lock_until, .. } = &mut *m;
        if now < *global_lock_until {
            return Err(ArmFail::Plain(ApiErr::new(429, "arming is locked for a while after too many wrong codes")));
        }
        let s = sess.get_mut(sid).ok_or_else(|| ArmFail::Plain(ApiErr::new(500, "state")))?;
        if now < s.lock_until {
            return Err(ArmFail::Plain(ApiErr::new(429, "too many wrong codes in this browser session; try again in a few minutes")));
        }
        s.arm_ops.retain(|t| now.saturating_sub(*t) < RATE_WINDOW_MS);
        if s.arm_ops.len() >= ARM_RATE_MAX {
            return Err(ArmFail::Plain(ApiErr::new(429, "too many arm/disarm requests, slow down")));
        }
        s.arm_ops.push_back(now);
        if let Some(f) = s.first_arm {
            if now.saturating_sub(f) >= ARM_CAP.as_millis() as u64 {
                return Err(ArmFail::Plain(ApiErr::new(403, "the 60 minute edit time of this browser session is used up; open the link again for a new session")));
            }
        }
        let want = self.code.as_bytes();
        let got = norm_code(given);
        if sec::ct_eq(got.as_bytes(), want) {
            s.fails = 0;
            return Ok(());
        }
        let mut what = "arm-failed";
        s.fails += 1;
        if s.fails >= SESS_FAIL_MAX {
            s.fails = 0;
            s.lock_until = now + SESS_LOCK.as_millis() as u64;
            what = "arm-failed-session-locked";
        }
        global_fails.retain(|t| now.saturating_sub(*t) < GLOBAL_LOCK.as_millis() as u64);
        global_fails.push_back(now);
        if global_fails.len() >= GLOBAL_FAIL_MAX {
            global_fails.clear();
            *global_lock_until = now + GLOBAL_LOCK.as_millis() as u64;
            what = "arm-failed-global-locked";
        }
        Err(ArmFail::Wrong(what))
    }

    fn apply_arm(&self, sid: &str) -> Result<(), ApiErr> {
        let now = self.now_ms();
        let mut m = self.lock()?;
        Edit::ensure(&mut m, sid, now)?;
        if let Some(prev) = m.armed_sid.take() {
            if prev != sid {
                if let Some(p) = m.sess.get_mut(&prev) {
                    p.armed_at = None;
                }
            }
        }
        m.armed_sid = Some(sid.to_string());
        let s = m.sess.get_mut(sid).ok_or_else(|| ApiErr::new(500, "state"))?;
        s.armed_at = Some(now);
        s.first_arm.get_or_insert(now);
        s.last = now;
        Ok(())
    }

    fn apply_disarm(&self, sid: &str) -> Result<(), ApiErr> {
        let mut m = self.lock()?;
        if m.armed_sid.as_deref() == Some(sid) {
            m.armed_sid = None;
        }
        if let Some(s) = m.sess.get_mut(sid) {
            s.armed_at = None;
        }
        Ok(())
    }
}

enum ArmFail {
    Plain(ApiErr),
    Wrong(&'static str),
}

/// Escape what `serde_json` leaves raw but which can hide or forge text in a log viewer.
fn escape_special(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        let n = c as u32;
        let special = c.is_control() || matches!(n, 0x200E | 0x200F | 0x061C | 0x2028 | 0x2029 | 0x202A..=0x202E | 0x2066..=0x2069 | 0xFEFF | 0x200B..=0x200D);
        if special {
            o.push_str(&format!("\\u{n:04x}"));
        } else {
            o.push(c);
        }
    }
    o
}

/// What `/api/info` tells the browser (the CSRF token only to the session it belongs to). Never the arm code.
pub fn status_json(st: &State, sid: Option<&str>, ip: IpAddr) -> Value {
    if !st.edit.enabled {
        return json!({ "enabled": false, "armed": false });
    }
    let Some(sid) = sid else { return json!({ "enabled": true, "armed": false }) };
    st.edit
        .with_sess(sid, |s, now| {
            if let Some(rem) = Edit::trust_left(s, ip, now) {
                // owner device (Tailscale): no code; the page shows no countdown, the server still expires it
                return json!({ "enabled": true, "armed": true, "codeRequired": false, "ownerDevice": true, "expiresIn": rem.div_ceil(1000), "csrf": s.csrf, "idleSecs": TRUST_IDLE.as_secs(), "capSecs": TRUST_CAP.as_secs() });
            }
            let rem = Edit::remaining(s, now);
            json!({ "enabled": true, "armed": rem.is_some(), "expiresIn": rem.map(|r| r.div_ceil(1000)).unwrap_or(0), "csrf": s.csrf, "idleSecs": ARM_IDLE.as_secs(), "capSecs": ARM_CAP.as_secs(), "codeRequired": true })
        })
        .unwrap_or_else(|_| json!({ "enabled": true, "armed": false }))
}

// ---------------------------------------------------------------- gate

pub struct Gate {
    pub sid: String,
    pub op: &'static str,
}

/// Which write endpoint (POST only) a request targets.
pub fn write_op(req: &Request) -> Option<&'static str> {
    if req.method != "POST" {
        return None;
    }
    Some(match req.path.as_str() {
        "/api/arm" => "arm",
        "/api/disarm" => "disarm",
        "/api/stage" => "stage",
        "/api/unstage" => "unstage",
        "/api/discard" => "discard",
        "/api/commit" => "commit",
        "/api/save" => "save",
        "/api/resolve" => "resolve",
        _ => return None,
    })
}

/// All pre-body checks of a write request (see the module docs for the order). Nothing is counted here:
/// the quota and the sliding window move only once the body parsed (`charge`) and the operation went through.
pub fn gate(st: &State, req: &Request, kind: AuthKind, op: &'static str, sid: Option<String>) -> Result<Gate, ApiErr> {
    if !st.edit.enabled {
        return Err(ApiErr::new(403, "read-only: this server was started with --read-only (or on a LAN address)"));
    }
    let sid = match (kind, sid) {
        (AuthKind::Cookie, Some(s)) => s,
        _ => return Err(ApiErr::new(403, "a browser session is required for write requests")),
    };
    let ct = req.header("content-type").unwrap_or("").to_ascii_lowercase();
    if !(ct == "application/json" || ct.starts_with("application/json;")) {
        return Err(ApiErr::new(415, "write requests must be application/json"));
    }
    let given = req.header("x-nib-csrf").unwrap_or("").to_string();
    let now = st.edit.now_ms();
    let mut m = st.edit.lock()?;
    Edit::ensure(&mut m, &sid, now)?;
    let Inner { sess, global_writes, .. } = &mut *m;
    let s = sess.get_mut(&sid).ok_or_else(|| ApiErr::new(500, "state"))?;
    if given.is_empty() || !sec::ct_eq(given.as_bytes(), s.csrf.as_bytes()) {
        return Err(ApiErr::new(403, "missing or wrong CSRF token"));
    }
    if op != "arm" && op != "disarm" {
        st.edit.may_write(s, req.peer.ip(), now)?;
        s.writes.retain(|t| now.saturating_sub(*t) < RATE_WINDOW_MS);
        global_writes.retain(|t| now.saturating_sub(*t) < RATE_WINDOW_MS);
        if s.writes.len() >= RATE_MAX || global_writes.len() >= GLOBAL_RATE_MAX {
            return Err(ApiErr::new(429, "too many write requests, slow down"));
        }
    }
    drop(m);
    Ok(Gate { sid, op })
}

/// Audit line "this operation is about to run" (the operation does not run if it cannot be written).
fn begin(st: &State, req: &Request, op: &str, detail: &str) -> Result<(), ApiErr> {
    st.edit.audit_json(json!({ "ip": req.peer.ip().to_string(), "op": op, "detail": detail }))
}

/// Parse the JSON body, then count the request against the quotas.
fn body_charged(st: &State, req: &Request, g: &Gate) -> Result<Value, ApiErr> {
    let v = body(req)?;
    st.edit.charge(&g.sid, g.op, req.peer.ip())?;
    Ok(v)
}

/// Run the endpoint, then record the outcome (best effort; the "begin" line was already written).
pub fn dispatch(st: &State, req: &Request, g: &Gate) -> Response {
    let r = match g.op {
        "arm" => arm(st, req, g),
        "disarm" => disarm(st, req, g),
        "stage" => stage_like(st, req, g, Mode::Stage),
        "unstage" => stage_like(st, req, g, Mode::Unstage),
        "discard" => discard(st, req, g),
        "commit" => commit(st, req, g),
        "save" => save(st, req, g),
        "resolve" => resolve(st, req, g),
        _ => Err(ApiErr::new(404, "not found")),
    };
    let resp = match r {
        Ok(r) => r,
        Err(ApiErr(c, m)) => Response::error(c, &m),
    };
    if g.op != "arm" && g.op != "disarm" {
        // a valid attempt (done, or refused as a conflict) keeps the session alive; malformed requests do not
        if resp.status < 400 || resp.status == 409 {
            st.edit.slide(&g.sid, req.peer.ip());
        }
        let _ = st.edit.audit_json(json!({ "ip": req.peer.ip().to_string(), "op": g.op, "result": resp.status }));
    }
    resp
}

// ---------------------------------------------------------------- arm / disarm

fn arm(st: &State, req: &Request, g: &Gate) -> R {
    let v = body(req)?;
    let code = str_of(&v, "code").map_err(|_| ApiErr::new(400, "the arm code is required (ask the agent or the console that started the server)"))?;
    let ip = req.peer.ip().to_string();
    match st.edit.verify_code(&g.sid, code) {
        Ok(()) => {}
        Err(ArmFail::Plain(e)) => return Err(e),
        Err(ArmFail::Wrong(what)) => {
            st.edit.audit_failure(&ip, what);
            return Err(ApiErr::new(403, "wrong arm code"));
        }
    }
    begin(st, req, "arm", "-")?;
    st.edit.apply_arm(&g.sid)?;
    ok(status_json(st, Some(&g.sid), req.peer.ip()))
}

fn disarm(st: &State, req: &Request, g: &Gate) -> R {
    st.edit.charge(&g.sid, "disarm", req.peer.ip())?;
    begin(st, req, "disarm", "-")?;
    st.edit.apply_disarm(&g.sid)?;
    ok(status_json(st, Some(&g.sid), req.peer.ip()))
}

// ---------------------------------------------------------------- owner devices (Tailscale)

/// True when `ip` is a device of the same Tailscale user as this machine: `tailscale whois` names the same user id as
/// `tailscale status` (Self), and neither node is tagged and the peer is not shared in from another tailnet. Any
/// error (no tailscale, timeout, unknown peer, loopback) is false: the session then needs the arm code.
pub fn tailnet_owner_device(ip: IpAddr) -> bool {
    let ip = ip.to_canonical();
    if ip.is_loopback() || !is_tailnet_range(ip) {
        return false;
    }
    let Some(me) = crate::cli::tailscale_json(&["status", "--json", "--peers=false"]) else { return false };
    let Some(who) = crate::cli::tailscale_json(&["whois", "--json", &ip.to_string()]) else { return false };
    owner_matches(&me, &who)
}

fn tagged(v: Option<&Value>) -> bool {
    v.and_then(Value::as_array).map(|a| !a.is_empty()).unwrap_or(false)
}

/// The decision of [`tailnet_owner_device`] on the two JSON documents (`status --json`, `whois --json`).
pub fn owner_matches(status: &Value, whois: &Value) -> bool {
    let me = &status["Self"];
    let node = &whois["Node"];
    let (Some(my_user), Some(their_user)) = (me["UserID"].as_u64(), node["User"].as_u64()) else { return false };
    let shared = node.get("Sharer").and_then(Value::as_u64).map(|s| s != 0).unwrap_or(false);
    my_user == their_user && !tagged(me.get("Tags")) && !tagged(node.get("Tags")) && !shared
}

// ---------------------------------------------------------------- request parsing / paths

fn body(req: &Request) -> Result<Value, ApiErr> {
    let v: Value = serde_json::from_slice(&req.body).map_err(|_| ApiErr::new(400, "invalid JSON body"))?;
    if !v.is_object() {
        return Err(ApiErr::new(400, "JSON object expected"));
    }
    Ok(v)
}

fn pick_root<'a>(st: &'a State, v: &Value) -> Result<(usize, &'a Root), ApiErr> {
    match v.get("root").and_then(Value::as_str) {
        Some(id) => root_by_id(st, Some(id)),
        None if st.roots.len() == 1 => Ok((0, &st.roots[0])),
        None => Err(ApiErr::new(400, "missing root")),
    }
}

fn str_of<'a>(v: &'a Value, k: &str) -> Result<&'a str, ApiErr> {
    v.get(k).and_then(Value::as_str).ok_or_else(|| ApiErr::new(400, format!("missing field: {k}")))
}

/// Validate a path for writing: syntax, secrets/.git blocklist (always, even with --allow-secrets-files),
/// no link/junction on any existing component, must stay inside the root. A missing tail is fine unless
/// `must_exist` (a deleted file can still be staged or restored).
fn wpath(root: &Root, rel: &str, must_exist: bool) -> Result<String, ApiErr> {
    let comps = sec::rel_components(rel)?;
    if comps.is_empty() {
        return Err(ApiErr::new(400, "missing path"));
    }
    let norm = comps.join("/");
    if sec::blocked_rel(&norm, false) {
        return Err(ApiErr::new(403, "path is blocked (secrets and .git are never written)"));
    }
    let mut cur = root.path.clone();
    let mut all = true;
    for c in &comps {
        cur.push(c);
        match std::fs::symlink_metadata(&cur) {
            Ok(m) => {
                if sys::is_link(&m) {
                    return Err(ApiErr::new(403, "links are not followed"));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !must_exist => {
                all = false;
                break;
            }
            Err(_) => return Err(ApiErr::new(404, "not found")),
        }
    }
    if all {
        let canon = sec::canonical(&cur).map_err(|_| ApiErr::new(404, "not found"))?;
        let tail = canon.strip_prefix(&root.path).map_err(|_| ApiErr::new(403, "path escapes the root"))?;
        if sec::blocked_rel(&sec::rel_string(tail), false) {
            return Err(ApiErr::new(403, "path is blocked (secrets and .git are never written)"));
        }
    }
    Ok(norm)
}

fn audit_paths(paths: &[String]) -> String {
    let mut s = paths.iter().take(20).cloned().collect::<Vec<_>>().join(",");
    if paths.len() > 20 {
        s.push_str(&format!(",+{} more", paths.len() - 20));
    }
    s
}

/// Hash of the worktree file as the server sees it ("absent" when missing, "dir" for directories). Goes through
/// the same confinement as every other read (`wpath` + `sec::open_file`: no links, blocklist, final-path check)
/// and reads at most [`EDIT_MAX`] bytes; a bigger file is identified by size + modification time.
pub(crate) fn file_hash(root: &Root, rel: &str) -> Result<String, ApiErr> {
    let rel = wpath(root, rel, false)?;
    let p = root.path.join(&rel);
    let m = match std::fs::symlink_metadata(&p) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok("absent".into()),
        Err(_) => return Err(ApiErr::new(404, "cannot read file")),
    };
    if sys::is_link(&m) {
        return Err(ApiErr::new(403, "links are not followed"));
    }
    if m.is_dir() {
        return Ok("dir".into());
    }
    let (f, _) = sec::open_file(root, &rel, false)?;
    let meta = f.metadata().map_err(|_| ApiErr::new(404, "cannot read file"))?;
    if meta.len() > EDIT_MAX {
        let t = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
        return Ok(format!("big-{}-{t}", meta.len()));
    }
    let b = read_limited(f, EDIT_MAX)?;
    Ok(gitx::fnv_hex(&b))
}

/// Add `hunkHashes` (flattened over the files of the diff) and `fileHash` to a /api/diff result.
pub fn augment_diff(root: &Root, path: &str, v: &mut Value) {
    let hashes: Vec<String> = v["unified"].as_str().map(|u| gitx::split_diff(u).iter().flat_map(|f| f.hunks.iter().map(|h| gitx::fnv_hex(h.as_bytes()))).collect()).unwrap_or_default();
    v["hunkHashes"] = json!(hashes);
    if let Ok(comps) = sec::rel_components(path) {
        if !comps.is_empty() {
            if let Ok(h) = file_hash(root, &comps.join("/")) {
                v["fileHash"] = json!(h);
            }
        }
    }
}

// ---------------------------------------------------------------- git writes

fn git_input(st: &State, root: &Root, args: &[&str], input: &[u8]) -> Result<gitx::GitOut, ApiErr> {
    git_slot(st, root, |trust| gitx::run_with_input(&root.path, trust, args, input, Duration::from_secs(20), 64 * 1024))
}

fn git_ok(o: &gitx::GitOut, what: &str) -> Result<(), ApiErr> {
    if o.code == 0 {
        Ok(())
    } else {
        let e = gitx::err_of(o);
        if e.1 == "git command failed" {
            Err(ApiErr::new(400, format!("git {what} failed")))
        } else {
            Err(e)
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Stage,
    Unstage,
}

/// Rebuild one hunk's patch from the *current* diff (index + hash must match what the user saw).
///
/// The diff is produced with every setting that changes header paths pinned (`DIFF_FLAGS`: `a/` `b/` prefixes,
/// no `diff.relative`), and before anything is applied the header must name exactly `<root prefix><rel>`:
/// a user config such as `diff.noprefix` / `diff.relative` must never retarget a hunk at another file.
fn rebuild_hunk(st: &State, root: &Root, prefix: &str, rel: &str, staged: bool, index: usize, hash: &str) -> Result<Vec<u8>, ApiErr> {
    let mut args: Vec<&str> = vec!["diff"];
    if staged {
        args.push("--cached");
    }
    args.extend(DIFF_FLAGS);
    args.extend(["--no-renames", "-U3", "--", rel]);
    let o = git_run(st, root, &args, DIFF_CAP + 1)?;
    git_ok(&o, "diff")?;
    if o.truncated || o.stdout.len() > DIFF_CAP {
        return Err(ApiErr::new(413, "diff too large for hunk operations; use the whole file"));
    }
    let text = String::from_utf8(o.stdout).map_err(|_| ApiErr::new(415, "hunk operations need a UTF-8 diff; use the whole file"))?;
    let files = gitx::split_diff(&text);
    if files.len() != 1 {
        return Err(ApiErr::new(409, "the diff of this file changed; reload"));
    }
    let want = format!("diff --git a/{prefix}{rel} b/{prefix}{rel}");
    if files[0].header.lines().next() != Some(want.as_str()) {
        return Err(ApiErr::new(409, "the diff header does not name the expected file; refusing hunk operation (use the whole file)"));
    }
    let h = files[0].hunks.get(index).ok_or_else(|| ApiErr::new(409, "that hunk no longer exists; reload"))?;
    if !sec::ct_eq(gitx::fnv_hex(h.as_bytes()).as_bytes(), hash.as_bytes()) {
        return Err(ApiErr::new(409, "that hunk changed; reload"));
    }
    let mut patch = files[0].header.clone();
    patch.push_str(h);
    if !patch.ends_with('\n') {
        patch.push('\n');
    }
    Ok(patch.into_bytes())
}

fn apply_patch(st: &State, root: &Root, patch: &[u8], cached: bool, reverse: bool) -> Result<(), ApiErr> {
    let mut args: Vec<&str> = vec!["apply"];
    if cached {
        args.push("--cached");
    }
    if reverse {
        args.push("--reverse");
    }
    args.extend(["-p1", "--whitespace=nowarn", "-"]);
    let o = git_input(st, root, &args, patch)?;
    if o.code != 0 {
        return Err(ApiErr::new(409, "the change no longer applies (the file changed); reload"));
    }
    Ok(())
}

/// Refuse paths whose git attributes name a filter driver (LFS, git-crypt, ...): the server runs git with all
/// filters switched off, so staging / restoring / writing such a file would store the raw content.
fn refuse_filters(st: &State, root: &Root, rels: &[String]) -> Result<(), ApiErr> {
    let input = rels.join("\0") + "\0";
    let o = git_slot(st, root, |trust| gitx::run_with_input(&root.path, trust, &["check-attr", "-z", "--stdin", "filter"], input.as_bytes(), Duration::from_secs(20), 8 * 1024 * 1024))?;
    if o.code != 0 {
        if o.stderr.to_ascii_lowercase().contains("not a git repository") {
            return Ok(()); // a plain folder: nothing to filter
        }
        return Err(ApiErr::new(500, "cannot check git attributes; refusing"));
    }
    if o.truncated {
        return Err(ApiErr::new(500, "git attribute check too large; refusing"));
    }
    let parts: Vec<&[u8]> = o.stdout.split(|&b| b == 0).collect();
    for rec in parts.chunks(3) {
        if rec.len() == 3 {
            let val = String::from_utf8_lossy(rec[2]);
            if val != "unspecified" && val != "unset" {
                return Err(ApiErr::new(409, format!("this file uses a git filter ({val}, e.g. LFS); the web view does not stage, discard or save filtered files. Use git")));
            }
        }
    }
    Ok(())
}

/// Staging rules: no filtered files, nothing bigger than 5 MB (binary or not; smaller binaries are allowed).
fn refuse_staging(st: &State, root: &Root, rels: &[String]) -> Result<(), ApiErr> {
    for rel in rels {
        if let Ok(m) = std::fs::symlink_metadata(root.path.join(rel)) {
            if m.is_file() && m.len() > SAVE_HARD_MAX {
                return Err(ApiErr::new(413, format!("{rel} is larger than 5 MB; the web view does not stage it. Use git")));
            }
        }
    }
    refuse_filters(st, root, rels)
}

fn hunk_ref(v: &Value) -> Result<(String, usize, String), ApiErr> {
    let h = v.get("hunk").filter(|h| h.is_object()).ok_or_else(|| ApiErr::new(400, "missing hunk"))?;
    let path = str_of(h, "path").or_else(|_| str_of(v, "path"))?.to_string();
    let idx = h.get("index").and_then(Value::as_u64).ok_or_else(|| ApiErr::new(400, "missing hunk index"))? as usize;
    let hash = str_of(h, "hash")?.to_string();
    Ok((path, idx, hash))
}

fn stage_like(st: &State, req: &Request, g: &Gate, mode: Mode) -> R {
    let v = body_charged(st, req, g)?;
    let (idx, root) = pick_root(st, &v)?;
    let (_, prefix) = git_top(st, idx, root)?;
    let staging = mode == Mode::Stage;
    let op = if staging { "stage" } else { "unstage" };
    if v.get("hunk").is_some() {
        let (path, index, hash) = hunk_ref(&v)?;
        let rel = wpath(root, &path, false)?;
        if staging {
            refuse_staging(st, root, std::slice::from_ref(&rel))?;
        }
        begin(st, req, &format!("{op}-hunk"), &format!("{}:{rel}#{index}", root.id))?;
        let patch = rebuild_hunk(st, root, &prefix, &rel, !staging, index, &hash)?;
        apply_patch(st, root, &patch, true, !staging)?;
        return ok(json!({ "ok": true }));
    }
    let arr = v.get("paths").and_then(Value::as_array).ok_or_else(|| ApiErr::new(400, "missing paths"))?;
    if arr.is_empty() || arr.len() > MAX_PATHS {
        return Err(ApiErr::new(400, format!("give 1..{MAX_PATHS} paths")));
    }
    let mut rels: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for p in arr {
        let p = p.as_str().ok_or_else(|| ApiErr::new(400, "paths must be strings"))?;
        let rel = wpath(root, p, false)?;
        if staging && root.path.join(&rel).is_dir() {
            // a whole untracked/changed folder: stage its files one by one, skipping secrets
            let o = git_run(st, root, &["ls-files", "-z", "-o", "-m", "-d", "--exclude-standard", "--", rel.as_str()], 8 * 1024 * 1024)?;
            git_ok(&o, "ls-files")?;
            for n in gitx::nul_records(&o.stdout) {
                let n = String::from_utf8_lossy(n).into_owned();
                if wpath(root, &n, false).is_ok() && !leaf_is_nib_tmp(&n) && seen.insert(n.clone()) {
                    rels.push(n);
                }
            }
        } else if staging && leaf_is_nib_tmp(&rel) {
            return Err(ApiErr::new(400, "temporary save files (.*.nibsave-*.tmp) are never staged"));
        } else if seen.insert(rel.clone()) {
            rels.push(rel);
        }
    }
    if rels.is_empty() {
        return Err(ApiErr::new(400, "nothing to do"));
    }
    if rels.len() > 5000 {
        return Err(ApiErr::new(400, "too many files"));
    }
    if staging {
        refuse_staging(st, root, &rels)?;
    }
    begin(st, req, op, &format!("{}:{}", root.id, audit_paths(&rels)))?;
    let mut args: Vec<&str> = if staging { vec!["add", "--"] } else { vec!["reset", "-q", "--"] };
    args.extend(rels.iter().map(String::as_str));
    let o = git_run(st, root, &args, 64 * 1024)?;
    git_ok(&o, op)?;
    ok(json!({ "ok": true, "count": rels.len() }))
}

fn discard(st: &State, req: &Request, g: &Gate) -> R {
    let v = body_charged(st, req, g)?;
    let (idx, root) = pick_root(st, &v)?;
    let (_, prefix) = git_top(st, idx, root)?;
    if v.get("confirm") != Some(&Value::Bool(true)) {
        return Err(ApiErr::new(400, "discard needs confirm:true"));
    }
    let expect = str_of(&v, "expect")?;
    let hunk = v.get("hunk").is_some();
    let (path, hunk_idx, hunk_hash) = if hunk { hunk_ref(&v)? } else { (str_of(&v, "path")?.to_string(), 0, String::new()) };
    let rel = wpath(root, &path, false)?;
    refuse_filters(st, root, std::slice::from_ref(&rel))?;
    let cur = file_hash(root, &rel)?;
    if !sec::ct_eq(cur.as_bytes(), expect.as_bytes()) {
        return Ok(Response::json(409, &json!({ "error": "the file changed since you looked at it; reload before discarding", "currentHash": cur })));
    }
    if hunk {
        begin(st, req, "discard-hunk", &format!("{}:{rel}#{hunk_idx}", root.id))?;
        let patch = rebuild_hunk(st, root, &prefix, &rel, false, hunk_idx, &hunk_hash)?;
        apply_patch(st, root, &patch, false, true)?;
        return ok(json!({ "ok": true }));
    }
    let tracked = git_run(st, root, &["ls-files", "--error-unmatch", "--", rel.as_str()], 4096)?;
    begin(st, req, "discard", &format!("{}:{rel}", root.id))?;
    if tracked.code == 0 {
        let o = git_run(st, root, &["checkout-index", "-f", "--", rel.as_str()], 4096)?;
        git_ok(&o, "restore")?;
    } else {
        // untracked: discarding means deleting that one regular file (never a folder)
        // Confinement is re-run right before the delete (links, blocklist, final path of an opened handle).
        // Residual: a component swapped for a link in the microseconds between that check and remove_file
        // cannot be excluded without handle-relative deletes, which std does not offer.
        wpath(root, &rel, true)?;
        match std::fs::symlink_metadata(root.path.join(&rel)) {
            Ok(m) if m.is_file() && !sys::is_link(&m) => {}
            Ok(_) => return Err(ApiErr::new(400, "only single files can be discarded")),
            Err(_) => return Err(ApiErr::new(404, "not found")),
        }
        let (f, p) = sec::open_file(root, &rel, false).map_err(|ApiErr(c, m)| if c == 400 { ApiErr::new(400, "only single files can be discarded") } else { ApiErr(c, m) })?;
        drop(f);
        let m = std::fs::symlink_metadata(&p).map_err(|_| ApiErr::new(404, "not found"))?;
        if !m.is_file() || sys::is_link(&m) {
            return Err(ApiErr::new(400, "only single files can be discarded"));
        }
        std::fs::remove_file(&p).map_err(|_| ApiErr::new(500, "cannot delete the file"))?;
    }
    ok(json!({ "ok": true }))
}

fn commit(st: &State, req: &Request, g: &Gate) -> R {
    let v = body_charged(st, req, g)?;
    let (idx, root) = pick_root(st, &v)?;
    git_top(st, idx, root)?;
    let msg = str_of(&v, "message")?;
    let msg = msg.trim();
    if msg.is_empty() {
        return Err(ApiErr::new(400, "commit message is empty"));
    }
    if msg.len() > MESSAGE_MAX {
        return Err(ApiErr::new(400, format!("commit message is longer than {MESSAGE_MAX} bytes")));
    }
    if msg.contains('\0') {
        return Err(ApiErr::new(400, "commit message contains a NUL character"));
    }
    for key in ["user.name", "user.email"] {
        let o = git_run(st, root, &["config", "--get", key], 4096)?;
        if o.code != 0 || String::from_utf8_lossy(&o.stdout).trim().is_empty() {
            return Err(ApiErr::new(400, "commit author is not configured (git config user.name / user.email)"));
        }
    }
    let o = git_run(st, root, &["diff", "--cached", "--name-only", "-z", "--no-renames", "--ignore-submodules=all"], 8 * 1024 * 1024)?;
    git_ok(&o, "diff")?;
    let names: Vec<String> = gitx::nul_records(&o.stdout).map(|n| String::from_utf8_lossy(n).into_owned()).collect();
    if names.is_empty() {
        return Err(ApiErr::new(400, "nothing is staged"));
    }
    if names.iter().any(|n| sec::blocked_rel(n, false)) {
        return Err(ApiErr::new(403, "staged changes include files blocked by the secrets policy; unstage them first"));
    }
    begin(st, req, "commit", &format!("{} files={} msg_len={}", root.id, names.len(), msg.len()))?;
    let hooks = format!("core.hooksPath={}", gitx::NULL_FILE);
    let o = git_run(
        st,
        root,
        &["-c", hooks.as_str(), "-c", "commit.gpgsign=false", "-c", "core.editor=true", "commit", "--no-verify", "--no-gpg-sign", "--cleanup=whitespace", "-m", msg],
        64 * 1024,
    )?;
    git_ok(&o, "commit")?;
    let h = git_run(st, root, &["rev-parse", "--short", "HEAD"], 4096)?;
    ok(json!({ "ok": true, "commit": String::from_utf8_lossy(&h.stdout).trim(), "files": names.len() }))
}

// ---------------------------------------------------------------- file read / save

struct Text {
    text: String, // LF line endings, BOM removed
    bom: bool,
    crlf: bool,
    mixed: bool,
}

fn inspect_text(raw: &[u8]) -> Result<Text, ApiErr> {
    let bad = |m: &str| Err(ApiErr::new(415, m.to_string()));
    if raw.starts_with(&[0xFF, 0xFE]) || raw.starts_with(&[0xFE, 0xFF]) {
        return bad("UTF-16 files cannot be edited on the web");
    }
    let (bom, rest) = match raw.strip_prefix(&[0xEF, 0xBB, 0xBF][..]) {
        Some(r) => (true, r),
        None => (false, raw),
    };
    if rest.contains(&0) {
        return bad("binary file");
    }
    let s = std::str::from_utf8(rest).map_err(|_| ApiErr::new(415, "only UTF-8 text files can be edited"))?;
    let b = s.as_bytes();
    let (mut crlf, mut lf) = (0usize, 0usize);
    for (i, &c) in b.iter().enumerate() {
        if c == b'\n' {
            if i > 0 && b[i - 1] == b'\r' {
                crlf += 1;
            } else {
                lf += 1;
            }
        } else if c == b'\r' && b.get(i + 1) != Some(&b'\n') {
            return bad("file has bare CR line endings");
        }
    }
    let text = if crlf > 0 { s.replace("\r\n", "\n") } else { s.to_string() };
    Ok(Text { text, bom, crlf: crlf > lf, mixed: crlf > 0 && lf > 0 })
}

fn read_limited(f: File, max: u64) -> Result<Vec<u8>, ApiErr> {
    let mut buf = Vec::new();
    f.take(max + 1).read_to_end(&mut buf).map_err(|_| ApiErr::new(500, "cannot read the file"))?;
    if buf.len() as u64 > max {
        return Err(ApiErr::new(413, format!("file is larger than the web editor limit ({} KB)", max / 1024)));
    }
    Ok(buf)
}

fn open_for_edit(root: &Root, rel: &str) -> Result<(File, std::path::PathBuf), ApiErr> {
    let rel = wpath(root, rel, true)?;
    let (f, p) = sec::open_file(root, &rel, false)?;
    let len = f.metadata().map(|m| m.len()).unwrap_or(u64::MAX);
    if len > SAVE_HARD_MAX {
        return Err(ApiErr::new(413, "file is larger than 5 MB"));
    }
    if len > EDIT_MAX {
        return Err(ApiErr::new(413, format!("file is larger than the web editor limit ({} KB)", EDIT_MAX / 1024)));
    }
    Ok((f, p))
}

/// GET /api/edit/read: the whole text of a file for the editor, with the hash to send back on save.
pub fn read_file(st: &State, req: &Request) -> R {
    if !st.edit.enabled {
        return Err(ApiErr::new(403, "read-only: this server was started with --read-only (or on a LAN address)"));
    }
    let (_, root) = root_by_id(st, req.q("root"))?;
    let (f, _) = open_for_edit(root, req.q("path").unwrap_or(""))?;
    let raw = read_limited(f, EDIT_MAX)?;
    let t = inspect_text(&raw)?;
    ok(json!({ "content": t.text, "hash": gitx::fnv_hex(&raw), "eol": if t.crlf { "crlf" } else { "lf" }, "mixed": t.mixed, "bom": t.bom, "size": raw.len() }))
}

fn first_diff_line(a: &str, b: &str) -> usize {
    let mut n = 1;
    let (mut x, mut y) = (a.split('\n'), b.split('\n'));
    loop {
        match (x.next(), y.next()) {
            (Some(p), Some(q)) if p == q => n += 1,
            _ => return n,
        }
    }
}

fn leaf_is_nib_tmp(rel: &str) -> bool {
    is_nib_tmp(rel.rsplit('/').next().unwrap_or(rel))
}

/// `.<name>.nibsave-<hex>.tmp`: the temporary file of an in-flight (or crashed) save.
fn is_nib_tmp(name: &str) -> bool {
    name.starts_with('.') && name.contains(".nibsave-") && name.ends_with(".tmp")
}

/// Remove leftovers of crashed saves (older than a minute, so a concurrent save of a sibling is not hurt).
fn sweep_tmp(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten().take(20_000) {
        if !is_nib_tmp(&e.file_name().to_string_lossy()) {
            continue;
        }
        let Ok(m) = e.metadata() else { continue };
        let old = m.modified().ok().and_then(|t| t.elapsed().ok()).map(|d| d > Duration::from_secs(60)).unwrap_or(false);
        if m.is_file() && old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Write to a temp file next to the target, then rename over it. The temp file is created owner-only on unix
/// (permissions of the original are restored before the rename) and keeps the hidden/system/archive attributes
/// on Windows. Not preserved on Windows: a custom ACL, owner, alternate data streams (the new file inherits the
/// folder's ACL).
fn atomic_write(path: &Path, data: &[u8], orig: &std::fs::Metadata) -> Result<(), ApiErr> {
    let dir = path.parent().ok_or_else(|| ApiErr::new(500, "no parent folder"))?;
    sweep_tmp(dir);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dir.join(format!(".{name}.nibsave-{}.tmp", sys::random_hex(4).map_err(|e| ApiErr::new(500, e))?));
    let res = (|| -> std::io::Result<()> {
        let mut oo = std::fs::OpenOptions::new();
        oo.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            oo.mode(0o600);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            oo.attributes(orig.file_attributes() & (0x2 | 0x4 | 0x20));
        }
        let mut f = oo.open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        #[cfg(unix)]
        std::fs::set_permissions(&tmp, orig.permissions())?;
        let _ = orig;
        std::fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return Err(ApiErr::new(500, "cannot write the file"));
    }
    Ok(())
}

/// Every CRLF and lone CR becomes LF; borrowed when there is no CR at all.
fn normalize_eol(s: &str) -> Cow<'_, str> {
    if !s.contains('\r') {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\r' {
            if it.peek() == Some(&'\n') {
                it.next();
            }
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

fn save(st: &State, req: &Request, g: &Gate) -> R {
    let v = body_charged(st, req, g)?;
    let (_, root) = pick_root(st, &v)?;
    let path = str_of(&v, "path")?;
    let content = str_of(&v, "content")?;
    let expect = str_of(&v, "expect_hash")?;
    if content.len() as u64 > SAVE_HARD_MAX {
        return Err(ApiErr::new(413, "content is larger than 5 MB"));
    }
    if content.contains('\0') {
        return Err(ApiErr::new(400, "content contains a NUL character"));
    }
    let rel = wpath(root, path, true)?;
    refuse_filters(st, root, std::slice::from_ref(&rel))?;
    let (f, p) = open_for_edit(root, &rel)?;
    let meta = f.metadata().map_err(|_| ApiErr::new(500, "cannot stat the file"))?;
    if meta.permissions().readonly() {
        return Err(ApiErr::new(403, "the file is read-only"));
    }
    let raw = read_limited(f, EDIT_MAX)?;
    let cur = gitx::fnv_hex(&raw);
    let t = inspect_text(&raw)?;
    begin(st, req, "save", &format!("{}:{rel} bytes={}", root.id, content.len()))?;
    if !sec::ct_eq(cur.as_bytes(), expect.as_bytes()) {
        let line = first_diff_line(&t.text, &content.replace("\r\n", "\n"));
        return Ok(Response::json(409, &json!({ "error": "the file changed on disk since you opened it; reload it and redo your edit", "currentHash": cur, "hint": { "firstDifferenceLine": line, "diskBytes": raw.len() } })));
    }
    let lf = normalize_eol(content);
    let mut out: Vec<u8> = Vec::with_capacity(lf.len() + 3);
    if t.bom {
        out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    }
    if t.crlf {
        out.extend_from_slice(lf.replace('\n', "\r\n").as_bytes());
    } else {
        out.extend_from_slice(lf.as_bytes());
    }
    if out == raw {
        return ok(json!({ "ok": true, "hash": cur, "size": raw.len(), "unchanged": true }));
    }
    // Last look right before the swap: the confinement is re-run (links, blocklist, final path of the opened
    // handle) and the file must still be the one the user saw. Residual race: a folder swapped for a link in
    // the instant between this check and the rename is not excluded (std has no handle-relative rename).
    let again = open_for_edit(root, &rel).and_then(|(f2, p2)| read_limited(f2, EDIT_MAX).map(|b| (b, p2)));
    match again {
        Ok((now, p2)) if p2 == p && gitx::fnv_hex(&now) == cur => {}
        _ => return Ok(Response::json(409, &json!({ "error": "the file changed on disk while saving; nothing was written", "currentHash": file_hash(root, &rel).unwrap_or_default() }))),
    }
    atomic_write(&p, &out, &meta)?;
    ok(json!({ "ok": true, "hash": gitx::fnv_hex(&out), "size": out.len() }))
}

/// POST /api/resolve `{root, path, choices: ["ours"|"theirs"|"both"|"base", ...], stages, expect}`: write the merge
/// result for one conflicted file and `git add` it (the desktop merge view's "Save & mark resolved"). The merge is
/// rebuilt here from the index; `stages` (index object ids) and `expect` (working file hash) must still be what the
/// page showed, and every conflict needs a choice.
fn resolve(st: &State, req: &Request, g: &Gate) -> R {
    let v = body_charged(st, req, g)?;
    let (idx, root) = pick_root(st, &v)?;
    let (_, prefix) = git_top(st, idx, root)?;
    let rel = wpath(root, str_of(&v, "path")?, true)?;
    let stages = str_of(&v, "stages")?;
    let expect = str_of(&v, "expect")?;
    let names = v.get("choices").and_then(Value::as_array).ok_or_else(|| ApiErr::new(400, "missing choices"))?;
    refuse_staging(st, root, std::slice::from_ref(&rel))?;
    let mut l = crate::conflict::load(st, root, &prefix, &rel)?;
    if !sec::ct_eq(l.stages.as_bytes(), stages.as_bytes()) {
        return Ok(Response::json(409, &json!({ "error": "the conflict changed (merge state moved on); reload" })));
    }
    let cur = file_hash(root, &rel)?;
    if !sec::ct_eq(cur.as_bytes(), expect.as_bytes()) {
        return Ok(Response::json(409, &json!({ "error": "the file changed on disk since you opened it; reload", "currentHash": cur })));
    }
    let (count, _) = crate::merge3::counts(&l.segs);
    if names.len() != count {
        return Err(ApiErr::new(400, format!("{count} conflict(s): give one choice for each")));
    }
    let mut it = names.iter();
    for s in l.segs.iter_mut() {
        if let crate::merge3::Seg::Conflict(c) = s {
            let n = it.next().and_then(Value::as_str).unwrap_or("");
            c.choice = crate::merge3::Choice::from_name(n).ok_or_else(|| ApiErr::new(400, "every conflict needs a choice: ours, theirs, both or base"))?;
        }
    }
    let out = crate::merge3::text(&l.segs, l.crlf);
    if out.len() as u64 > SAVE_HARD_MAX {
        return Err(ApiErr::new(413, "the result is larger than 5 MB; use git"));
    }
    let p = root.path.join(&rel);
    let meta = std::fs::symlink_metadata(&p).map_err(|_| ApiErr::new(404, "not found"))?;
    if !meta.is_file() || sys::is_link(&meta) {
        return Err(ApiErr::new(400, "only regular files can be resolved here"));
    }
    if meta.permissions().readonly() {
        return Err(ApiErr::new(403, "the file is read-only"));
    }
    begin(st, req, "resolve", &format!("{}:{rel} conflicts={count}", root.id))?;
    // last look right before the swap (same confinement as save): still the file the user saw
    let again = file_hash(root, &rel)?;
    if !sec::ct_eq(again.as_bytes(), cur.as_bytes()) {
        return Ok(Response::json(409, &json!({ "error": "the file changed on disk while resolving; nothing was written" })));
    }
    atomic_write(&p, out.as_bytes(), &meta)?;
    let o = git_run(st, root, &["add", "--", rel.as_str()], 64 * 1024)?;
    git_ok(&o, "add")?;
    ok(json!({ "ok": true, "conflicts": count }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bind_policy() {
        let ok4 = |s: &str| bind_allows_edit(s.parse().unwrap());
        assert!(ok4("127.0.0.1") && ok4("::1") && ok4("100.64.0.1") && ok4("100.127.255.254") && ok4("fd7a:115c:a1e0::1") && ok4("::ffff:127.0.0.1"));
        assert!(!ok4("0.0.0.0") && !ok4("::") && !ok4("192.168.1.5") && !ok4("100.63.255.255") && !ok4("100.128.0.1") && !ok4("fd7a:115c:a1e1::1") && !ok4("10.0.0.1"));
    }

    #[test]
    fn text_inspection() {
        let t = inspect_text(b"\xEF\xBB\xBFa\r\nb\r\n").unwrap();
        assert!(t.bom && t.crlf && !t.mixed && t.text == "a\nb\n");
        let t = inspect_text(b"a\nb\r\nc\n").unwrap();
        assert!(!t.crlf && t.mixed);
        assert!(inspect_text(b"a\0b").is_err() && inspect_text(b"a\rb").is_err() && inspect_text(&[0xFF, 0xFE, 0x61, 0]).is_err() && inspect_text(&[0xC3, 0x28]).is_err());
        assert_eq!(first_diff_line("a\nb\nc", "a\nX\nc"), 2);
    }

    #[test]
    fn arm_window() {
        let s = Sess { armed_at: Some(0), first_arm: Some(0), ..Sess::new(String::new(), 0) };
        assert!(Edit::remaining(&s, 1000).is_some());
        assert!(Edit::remaining(&s, ARM_IDLE.as_millis() as u64 + 1).is_none());
        let s2 = Sess { armed_at: Some(0), first_arm: Some(0), last: ARM_CAP.as_millis() as u64 - 1000, ..s };
        assert_eq!(Edit::remaining(&s2, ARM_CAP.as_millis() as u64 - 500), Some(500));
        assert!(Edit::remaining(&s2, ARM_CAP.as_millis() as u64 + 1).is_none());
        // re-arming later does not move the cap
        let s3 = Sess { armed_at: Some(50 * 60_000), first_arm: Some(0), last: 50 * 60_000, ..s2 };
        assert_eq!(Edit::remaining(&s3, 55 * 60_000), Some(5 * 60_000));
        let _ = Instant::now();
    }

    #[test]
    fn owner_device_rules() {
        let me = json!({ "Self": { "UserID": 1, "Tags": null } });
        let w = |user: u64, tags: Value, sharer: Value| json!({ "Node": { "User": user, "Tags": tags, "Sharer": sharer } });
        assert!(owner_matches(&me, &w(1, Value::Null, Value::Null)), "same user, plain node");
        assert!(owner_matches(&me, &w(1, json!([]), json!(0))));
        assert!(!owner_matches(&me, &w(2, Value::Null, Value::Null)), "another user");
        assert!(!owner_matches(&me, &w(1, json!(["tag:server"]), Value::Null)), "tagged node");
        assert!(!owner_matches(&me, &w(1, Value::Null, json!(7))), "shared in");
        assert!(!owner_matches(&json!({ "Self": { "UserID": 1, "Tags": ["tag:ci"] } }), &w(1, Value::Null, Value::Null)), "tagged server");
        assert!(!owner_matches(&json!({}), &w(1, Value::Null, Value::Null)), "no status");
        assert!(!tailnet_owner_device("127.0.0.1".parse().unwrap()), "loopback is never an owner device");
        assert!(!tailnet_owner_device("192.168.1.5".parse().unwrap()));
    }

    #[test]
    fn trust_is_bound_to_the_address_and_expires() {
        let phone: IpAddr = "100.64.0.8".parse().unwrap();
        let host: IpAddr = "100.64.0.1".parse().unwrap();
        let mut s = Sess::new(String::new(), 0);
        s.trust = Some(Trust { ip: phone, at: 0, last: 0 });
        assert!(Edit::trust_left(&s, phone, 1000).is_some());
        assert!(Edit::trust_left(&s, host, 1000).is_none(), "a cookie replayed from another address is not trusted");
        assert!(Edit::trust_left(&s, phone, TRUST_IDLE.as_millis() as u64).is_none(), "idle");
        s.trust = Some(Trust { ip: phone, at: 0, last: TRUST_CAP.as_millis() as u64 - 1000 });
        assert!(Edit::trust_left(&s, phone, TRUST_CAP.as_millis() as u64).is_none(), "hard cap");
    }

    #[test]
    fn arm_code_shape_and_normalising() {
        let c = new_arm_code().unwrap();
        assert_eq!(c.len(), 8);
        assert!(c.bytes().all(|b| ARM_ALPHABET.contains(&b)));
        assert_ne!(new_arm_code().unwrap(), c);
        assert_eq!(norm_code(" abcd-efgh "), "ABCDEFGH");
    }

    #[test]
    fn log_escaping() {
        let e = escape_special("a\u{202e}b\u{2028}c\u{7f}d\u{200b}e");
        assert!(e.is_ascii(), "{e}");
        assert!(e.contains(r"\u202e") && e.contains(r"\u2028") && e.contains(r"\u007f"));
    }
}
