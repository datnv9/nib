//! The ONE place that holds the product name. Change these to rebrand.
//! Also compiled into the nib-shell dll (via #[path]), so keep it dependency-free.
#![allow(dead_code)]
pub const APP_NAME: &str = "Nib";
pub const BIN_NAME: &str = "nib";
/// Executable file name (BIN_NAME + ".exe" on Windows, BIN_NAME elsewhere; checked by a test).
#[cfg(windows)]
pub const EXE_NAME: &str = "nib.exe";
#[cfg(not(windows))]
pub const EXE_NAME: &str = "nib";
/// Portable-mode data folder (next to the exe).
pub const DATA_DIR: &str = "nib-data";
// Icon assets live in <repo>/assets/icon: app.ico (exe resource, see nib.rc), app-44.png (title bar / shell menu, see main.rs ICON_PNG).

/// Right-click menu labels (classic registry entries AND the Windows 11 top-level entry).
pub const LABEL_FILE: &str = "Open with Nib";
pub const LABEL_DIR: &str = "Open folder in Nib";

/// Windows 11 top-level menu: sparse package identity, folder (next to nib.exe) that holds our files, COM classes.
pub const PKG_NAME: &str = "Nib.ContextMenu";
pub const PKG_DIR: &str = "nib-shell";
/// Do-nothing exe inside the package folder (the manifest requires the Application executable in the package root).
pub const STUB_NAME: &str = "nib-menu.exe";
pub const DLL_NAME: &str = "nib_shell.dll";
pub const CLSID_FILE: u128 = 0x4E1B_0001_6D3A_4C5E_9B72_A1F0_5C3D_8E11;
pub const CLSID_DIR: u128 = 0x4E1B_0002_6D3A_4C5E_9B72_A1F0_5C3D_8E11;

/// "{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}" without braces.
pub fn guid_str(g: u128) -> String {
    let h = format!("{g:032X}");
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn consistent() {
        assert_eq!(EXE_NAME, if cfg!(windows) { format!("{BIN_NAME}.exe") } else { BIN_NAME.to_string() });
        assert!(LABEL_FILE.contains(APP_NAME) && LABEL_DIR.contains(APP_NAME));
        assert!(PKG_NAME.starts_with(APP_NAME));
        assert_eq!(guid_str(CLSID_FILE), "4E1B0001-6D3A-4C5E-9B72-A1F05C3D8E11");
    }
}
