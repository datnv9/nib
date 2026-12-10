//! Small platform layer: OS random, pid liveness, handle hygiene. Minimal FFI, no extra crates.
use std::path::PathBuf;

#[cfg(windows)]
mod ffi {
    use std::ffi::c_void;
    #[link(name = "bcrypt")]
    extern "system" {
        pub fn BCryptGenRandom(alg: *mut c_void, buf: *mut u8, len: u32, flags: u32) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        pub fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        pub fn CloseHandle(h: *mut c_void) -> i32;
        pub fn GetExitCodeProcess(h: *mut c_void, code: *mut u32) -> i32;
        pub fn GetStdHandle(n: u32) -> *mut c_void;
        pub fn GetFinalPathNameByHandleW(h: *mut c_void, buf: *mut u16, len: u32, flags: u32) -> u32;
        pub fn SetHandleInformation(h: *mut c_void, mask: u32, flags: u32) -> i32;
        pub fn SetConsoleCtrlHandler(f: Option<unsafe extern "system" fn(u32) -> i32>, add: i32) -> i32;
    }
}

/// Fill `buf` from the OS CSPRNG (BCryptGenRandom with the system-preferred RNG; /dev/urandom elsewhere).
/// Fails closed: an error is returned, never a weak fallback.
pub fn os_random(buf: &mut [u8]) -> Result<(), String> {
    #[cfg(windows)]
    {
        const USE_SYSTEM_PREFERRED_RNG: u32 = 2;
        // SAFETY: buf is a valid writable slice of the given length.
        let st = unsafe { ffi::BCryptGenRandom(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32, USE_SYSTEM_PREFERRED_RNG) };
        if st != 0 {
            return Err(format!("BCryptGenRandom failed (0x{st:08x})"));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        use std::io::Read;
        std::fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(buf))
            .map_err(|e| format!("cannot read /dev/urandom: {e}"))
    }
}

pub fn random_hex(bytes: usize) -> Result<String, String> {
    let mut b = vec![0u8; bytes];
    os_random(&mut b)?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// True when a process with this pid exists and has not exited. Never matches by name.
pub fn pid_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        const STILL_ACTIVE: u32 = 259;
        // SAFETY: plain Win32 calls; the handle is closed before returning.
        unsafe {
            let h = ffi::OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return false;
            }
            let mut code = 0u32;
            let ok = ffi::GetExitCodeProcess(h, &mut code);
            ffi::CloseHandle(h);
            ok != 0 && code == STILL_ACTIVE
        }
    }
    #[cfg(not(windows))]
    {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        let Ok(p) = i32::try_from(pid) else { return false };
        if p <= 0 {
            return false;
        }
        // SAFETY: signal 0 only checks that the process exists; it sends nothing. EPERM = alive but not ours.
        unsafe { kill(p, 0) == 0 || std::io::Error::last_os_error().raw_os_error() == Some(1) }
    }
}

/// Make the parent's own stdio handles non-inheritable so a detached child can never keep an
/// agent's capture pipe open (which would make the agent wait for EOF forever).
pub fn make_stdio_non_inheritable() {
    #[cfg(windows)]
    {
        // STD_INPUT_HANDLE=-10, STD_OUTPUT_HANDLE=-11, STD_ERROR_HANDLE=-12; HANDLE_FLAG_INHERIT=1
        for n in [-10i32, -11, -12] {
            // SAFETY: GetStdHandle/SetHandleInformation tolerate null / invalid handles (they just fail).
            unsafe {
                let h = ffi::GetStdHandle(n as u32);
                if !h.is_null() && h as isize != -1 {
                    ffi::SetHandleInformation(h, 1, 0);
                }
            }
        }
    }
}

static CTRL_C: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// True once Ctrl-C / console close was requested (Windows); lets the server remove its state file.
pub fn ctrl_c_requested() -> bool {
    CTRL_C.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn install_ctrl_c() {
    #[cfg(windows)]
    {
        unsafe extern "system" fn handler(_t: u32) -> i32 {
            CTRL_C.store(true, std::sync::atomic::Ordering::Relaxed);
            1
        }
        // SAFETY: registers a handler that only stores to an atomic.
        unsafe {
            ffi::SetConsoleCtrlHandler(Some(handler), 1);
        }
    }
    #[cfg(unix)]
    {
        extern "C" {
            fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
        }
        extern "C" fn handler(_sig: i32) {
            CTRL_C.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        // SAFETY: registers a handler that only stores to an atomic (async-signal-safe). 2 = SIGINT, 15 = SIGTERM.
        unsafe {
            signal(2, handler);
            signal(15, handler);
        }
    }
}

/// Directory for state files. `NIB_DATA_DIR` wins (the GUI passes its own data_dir()); else portable
/// marker next to the exe; else %LOCALAPPDATA%/Nib (then %APPDATA%, then the exe dir). Never created here.
pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("NIB_DATA_DIR") {
        if !d.is_empty() {
            return PathBuf::from(d);
        }
    }
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())).unwrap_or_default();
    if ["nib.portable", "portable.flag"].iter().any(|f| exe_dir.join(f).is_file()) {
        return exe_dir.join("nib-data");
    }
    for var in ["LOCALAPPDATA", "APPDATA"] {
        if let Some(a) = std::env::var_os(var) {
            if !a.is_empty() {
                return PathBuf::from(a).join("Nib");
            }
        }
    }
    #[cfg(not(windows))]
    if let Some(d) = unix_data_dir() {
        return d;
    }
    exe_dir.join("nib-data")
}

/// Data folder on Unix: macOS ~/Library/Application Support/Nib; elsewhere $XDG_DATA_HOME/nib or ~/.local/share/nib.
#[cfg(not(windows))]
pub fn unix_data_dir() -> Option<PathBuf> {
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if cfg!(target_os = "macos") {
        return env("HOME").map(|h| h.join("Library/Application Support/Nib"));
    }
    env("XDG_DATA_HOME").filter(|p| p.is_absolute()).map(|p| p.join("nib")).or_else(|| env("HOME").map(|h| h.join(".local/share/nib")))
}

/// Config folder on Unix (the editor's settings): macOS = the same Application Support/Nib; elsewhere $XDG_CONFIG_HOME/nib or ~/.config/nib.
#[cfg(not(windows))]
pub fn unix_config_dir() -> Option<PathBuf> {
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if cfg!(target_os = "macos") {
        return unix_data_dir();
    }
    env("XDG_CONFIG_HOME").filter(|p| p.is_absolute()).map(|p| p.join("nib")).or_else(|| env("HOME").map(|h| h.join(".config/nib")))
}

/// Command::creation_flags(CREATE_NO_WINDOW) on Windows, no-op elsewhere.
pub fn no_window(cmd: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

pub fn detached(cmd: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000 | 0x0000_0008); // CREATE_NO_WINDOW | DETACHED_PROCESS
    }
    cmd
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Windows reparse-point attribute (symlink, junction, mount point, cloud placeholder ...).
pub fn is_reparse(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

pub fn is_link(meta: &std::fs::Metadata) -> bool {
    meta.file_type().is_symlink() || is_reparse(meta)
}

/// Where the OS says the already opened file really lives (Windows: GetFinalPathNameByHandleW on the
/// handle; Linux: /proc/self/fd). `None` when unsupported or the query fails.
pub fn final_path(f: &std::fs::File) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        use std::os::windows::io::AsRawHandle;
        let mut buf = vec![0u16; 32768];
        // SAFETY: the handle is valid for the lifetime of `f`; buf is writable for buf.len() units.
        let n = unsafe { ffi::GetFinalPathNameByHandleW(f.as_raw_handle(), buf.as_mut_ptr(), buf.len() as u32, 0) } as usize;
        if n == 0 || n >= buf.len() {
            return None;
        }
        Some(PathBuf::from(std::ffi::OsString::from_wide(&buf[..n])))
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::io::AsRawFd;
        std::fs::read_link(format!("/proc/self/fd/{}", f.as_raw_fd())).ok()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = f;
        None
    }
}

/// Restrict a file to the current user only (the state file holds the bearer token).
/// Windows: remove inherited ACEs and grant only the current user (icacls); elsewhere mode 0600.
pub fn restrict_to_current_user(path: &std::path::Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        let user = std::env::var("USERNAME").map_err(|_| "USERNAME is not set".to_string())?;
        let who = match std::env::var("USERDOMAIN") {
            Ok(d) if !d.is_empty() => format!("{d}\\{user}"),
            _ => user,
        };
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        let mut cmd = std::process::Command::new(format!("{root}\\System32\\icacls.exe"));
        cmd.arg(path).arg("/inheritance:r").arg("/grant:r").arg(format!("{who}:F"));
        cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        cmd.env_remove("NIB_WEB_TOKEN");
        no_window(&mut cmd);
        match cmd.status() {
            Ok(st) if st.success() => Ok(()),
            Ok(st) => Err(format!("icacls failed ({st})")),
            Err(e) => Err(format!("cannot run icacls: {e}")),
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = path;
        Ok(())
    }
}

/// Escape control characters (and DEL) so request data cannot forge or hide log lines.
pub fn sanitize_log(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_control() {
            o.push_str(&format!("\\x{:02x}", c as u32 & 0xff));
        } else {
            o.push(c);
        }
    }
    o
}
