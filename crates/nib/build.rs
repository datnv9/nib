use std::env;
#[cfg(windows)]
use std::{path::PathBuf, process::Command};

fn main() {
    // The target OS (not cfg!, which describes the build host) decides: only Windows targets get a resource and the shell dll.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        windows_only();
    }
}

#[cfg(windows)]
fn windows_only() {
    println!("cargo:rerun-if-changed=nib.rc");
    println!("cargo:rerun-if-changed=../../assets/icon/app.ico");
    embed_resource::compile("nib.rc", embed_resource::NONE).manifest_required().unwrap();
    build_shell_dll();
}

#[cfg(not(windows))]
fn windows_only() {}

#[cfg(windows)]
/// Build crates/nib-shell (release, tiny) into OUT_DIR so nib.exe can embed the bytes (include_bytes!) and extract them
/// only when the Windows 11 menu is installed. Nested cargo with its own target dir (no lock clash).
fn build_shell_dll() {
    for p in ["../nib-shell/src", "../nib-shell/Cargo.toml", "../../Cargo.toml", "../../Cargo.lock", "src/branding.rs"] { println!("cargo:rerun-if-changed={p}"); }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let tdir = out.join("shell-target");
    let st = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args(["build", "--release", "--locked", "--offline", "--manifest-path", "../nib-shell/Cargo.toml", "--target-dir"]).arg(&tdir)
        .env_remove("CARGO_TARGET_DIR").env_remove("RUSTC_WORKSPACE_WRAPPER")
        .env("CARGO_PROFILE_RELEASE_OPT_LEVEL", "z").env("CARGO_PROFILE_RELEASE_LTO", "true")
        .status().expect("run cargo for nib-shell");
    assert!(st.success(), "building nib-shell failed");
    std::fs::copy(tdir.join("release").join("nib_shell.dll"), out.join("nib_shell.dll")).expect("copy nib_shell.dll");
    std::fs::copy(tdir.join("release").join("nib_menu.exe"), out.join("nib_menu.exe")).expect("copy nib_menu.exe");
}
