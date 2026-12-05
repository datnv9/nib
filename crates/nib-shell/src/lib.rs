//! Windows 11 top-level context menu handler (IExplorerCommand) for Nib. Runs out-of-process in a dllhost
//! surrogate declared by the sparse package manifest. Never logs, never writes files, never panics (panic=abort).
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, Ordering};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::UI::Shell::*;

#[path = "../../nib/src/branding.rs"]
mod branding;

static HMOD: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// Folder that contains this dll (the package root, <exe dir>/nib-shell). Buffer grows for long paths.
fn dll_dir() -> Option<std::path::PathBuf> {
    let h = HMODULE(HMOD.load(Ordering::Acquire));
    let mut len = 512usize;
    while len <= 65536 {
        let mut buf = vec![0u16; len];
        let n = unsafe { GetModuleFileNameW(Some(h), &mut buf) } as usize;
        if n == 0 { return None; }
        if n < len { return std::path::PathBuf::from(String::from_utf16_lossy(&buf[..n])).parent().map(|p| p.to_path_buf()); }
        len *= 2;
    }
    None
}

/// Absolute path of nib.exe: next to the package folder.
fn nib_exe() -> Option<std::path::PathBuf> {
    let d = dll_dir()?;
    d.parent().map(|p| p.join(branding::EXE_NAME)).filter(|p| p.is_file())
}

#[implement(IExplorerCommand)]
struct Cmd { folder: bool }

impl IExplorerCommand_Impl for Cmd_Impl {
    fn GetTitle(&self, _i: Ref<'_, IShellItemArray>) -> Result<PWSTR> {
        let s = HSTRING::from(if self.folder { branding::LABEL_DIR } else { branding::LABEL_FILE });
        unsafe { SHStrDupW(&s) }
    }
    fn GetIcon(&self, _i: Ref<'_, IShellItemArray>) -> Result<PWSTR> {
        let exe = nib_exe().ok_or_else(|| Error::from(E_FAIL))?;
        let s = HSTRING::from(format!("{},0", exe.display()));
        unsafe { SHStrDupW(&s) }
    }
    fn GetToolTip(&self, _i: Ref<'_, IShellItemArray>) -> Result<PWSTR> { Err(E_NOTIMPL.into()) }
    fn GetCanonicalName(&self) -> Result<GUID> { Ok(GUID::from_u128(if self.folder { branding::CLSID_DIR } else { branding::CLSID_FILE })) }
    fn GetState(&self, _i: Ref<'_, IShellItemArray>, _slow: BOOL) -> Result<u32> { Ok(ECS_ENABLED.0 as u32) }
    fn Invoke(&self, items: Ref<'_, IShellItemArray>, _bc: Ref<'_, IBindCtx>) -> Result<()> {
        let exe = nib_exe().ok_or_else(|| Error::from(E_FAIL))?;
        let Some(arr) = items.as_ref() else { return Ok(()) };
        let n = unsafe { arr.GetCount()? }.min(16);
        // One nib process for the whole selection (Nib opens the first folder as root and the files as tabs).
        let mut paths: Vec<std::path::PathBuf> = vec![];
        for i in 0..n {
            let Ok(it) = (unsafe { arr.GetItemAt(i) }) else { continue };
            let Ok(p) = (unsafe { it.GetDisplayName(SIGDN_FILESYSPATH) }) else { continue };
            let path = unsafe { p.to_string() };
            unsafe { CoTaskMemFree(Some(p.0 as *const c_void)) };
            if let Ok(path) = path { paths.push(std::path::PathBuf::from(path)); }
        }
        let Some(first) = paths.first() else { return Ok(()) };
        // Working directory = the first target itself (folder) or its folder.
        let cwd = if first.is_dir() { Some(first.clone()) } else { first.parent().map(|p| p.to_path_buf()) };
        let mut c = std::process::Command::new(&exe);
        c.args(&paths);
        if let Some(d) = cwd { c.current_dir(d); }
        // Fire and forget: the Child handle is dropped without waiting.
        let _ = c.spawn();
        Ok(())
    }
    fn GetFlags(&self) -> Result<u32> { Ok(ECF_DEFAULT.0 as u32) }
    fn EnumSubCommands(&self) -> Result<IEnumExplorerCommand> { Err(E_NOTIMPL.into()) }
}

#[implement(IClassFactory)]
struct Factory { folder: bool }

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<'_, IUnknown>, riid: *const GUID, out: *mut *mut c_void) -> Result<()> {
        if outer.is_some() { return Err(CLASS_E_NOAGGREGATION.into()); }
        let c: IExplorerCommand = Cmd { folder: self.folder }.into();
        if riid.is_null() || out.is_null() { return Err(E_POINTER.into()); }
        unsafe { c.query(riid, out).ok() }
    }
    fn LockServer(&self, _f: BOOL) -> Result<()> { Ok(()) }
}

#[no_mangle]
extern "system" fn DllMain(h: HMODULE, reason: u32, _r: *mut c_void) -> BOOL {
    if reason == 1 { HMOD.store(h.0, Ordering::Release); }
    TRUE
}

#[no_mangle]
extern "system" fn DllGetClassObject(clsid: *const GUID, riid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    unsafe {
        if clsid.is_null() || riid.is_null() || out.is_null() { return E_POINTER; }
        let folder = if *clsid == GUID::from_u128(branding::CLSID_FILE) { false } else if *clsid == GUID::from_u128(branding::CLSID_DIR) { true } else { return CLASS_E_CLASSNOTAVAILABLE };
        let f: IClassFactory = Factory { folder }.into();
        f.query(riid, out)
    }
}

#[no_mangle]
/// Never unload: the surrogate process owns our lifetime and exits on its own when idle.
extern "system" fn DllCanUnloadNow() -> HRESULT { S_FALSE }
