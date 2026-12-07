# Install, distribution and uninstall

## What the release is

Each GitHub release has `nib-<version>-windows-x64.zip` and a `.sha256` file with its checksum. They are built by `.github/workflows/release.yml` (push a tag such as `v0.1.0`, or run the workflow by hand to get a `dev-` build as a workflow artifact). Verify a download with `certutil -hashfile nib-<version>-windows-x64.zip SHA256` and compare with the `.sha256` file. The zip holds `nib.exe`, `nib-web.exe`, the READMEs and `docs\`. The table below describes the files from a `target\release` build (version 0.1.0).

| File | Size | Role | Required |
|---|---|---|---|
| `nib.exe` | about 38.7 MB | The editor and the whole CLI (`serve`, `preview`, `changes`, `status`, `stop`, menu and PATH commands). The tiny shell handler DLL and a stub exe are embedded inside it (`include_bytes!`). | Yes. The only required file. |
| `nib_shell.dll` | about 205 KB | Explorer context-menu handler (COM, IExplorerCommand). Built by `crates/nib-shell`. | No. Already embedded in `nib.exe`; written to disk only by `--install-menu` on Windows 11. The loose copy in `target\release` is a build by-product. |
| `nib_menu.exe` | about 100 KB | Do-nothing stub that the sparse package manifest needs as its "Application executable". Embedded in `nib.exe`; written as `nib-menu.exe`. | No. Same as above. |
| `nib-web.exe` | about 10.5 MB | Headless build of the same web server and CLI, no GUI code. Useful on a machine without a desktop session. Also used by integration tests. | No. `nib.exe` already does everything it does. |
| `crates/nib/pkg/AppxManifest.xml` | source only | Template for the sparse MSIX identity (Windows 11 top-level menu). Compiled into `nib.exe` and written next to it at install time. | No (not shipped). |

Answer: the product is a single exe (`nib.exe`). It is not a set of files you must keep together. There is no installer today.

When you run `nib --install-menu` on Windows 11, nib.exe creates a folder `nib-shell\` next to itself containing `nib_shell.dll`, `nib-menu.exe`, `AppxManifest.xml`, `logo.png`, and registers it as a sparse package. Therefore after installing the menu, do not move or delete `nib.exe` or that folder: run `nib --uninstall-menu` first.

## Requirements on the target PC

- Windows 10 version 1903 or later, or Windows 11, x64.
- No Visual C++ Redistributable: the C runtime is linked statically (`.cargo/config.toml`, `+crt-static`), so a clean Windows PC is enough.
- Other system DLLs it imports (all part of Windows): d3d11, dxgi, dcomp, dwrite, dwmapi, icuuc, uiautomationcore, comctl32 and similar. A GPU or the Windows software renderer (WARP) with DirectX 11 is needed.
- WebView2 Runtime, only for HTML and Mermaid preview in the desktop app. It is preinstalled on Windows 11 and on current Windows 10 with Microsoft Edge. It is probed on first use, not at startup. Without it, only those previews are unavailable.
- git for the Changes, diff and blame features. Nib uses, in order: `git.exe` on PATH, `%ProgramFiles%\Git`, `%LOCALAPPDATA%\Programs\Git`, then a portable Git it downloaded itself. Without any, the app (when a repository is opened, or Help > Get Git…) and `nib setup git` download the official MinGit (version pinned in `crates/nib-web/src/gitbin.rs`, about 52 MB, SHA-256 checked, fetched with the Windows `curl.exe` and unpacked with `tar.exe`) into `nib-git\` next to `nib.exe`, or `%LOCALAPPDATA%\Nib\git` when that folder is not writable. If the download fails, or with `--winget`, it installs Git for Windows system-wide with winget (Windows asks for admin). `nib changes` / `nib serve` in a console ask before downloading; from a script or agent they print the hint instead. `nib setup git --status` shows which git is used.
- For the Windows 11 top-level right-click entry: Developer Mode turned on (Settings > System > For developers). No admin rights and no certificate are needed.

## Install on another PC (portable copy)

1. Copy `nib.exe` to a folder you own, for example `C:\Tools\nib\`.
2. Run `nib.exe`. It works immediately.
3. Optional, for the right-click entry and a `nib` command in every terminal:
   ```
   C:\Tools\nib\nib.exe --install-menu --add-to-path
   ```
   Open a new terminal afterwards so PATH is re-read. `nib --status` prints the state of the menu, package identity and PATH; `nib --path-status` prints the PATH state only.
4. Optional portable mode: create an empty file named `nib.portable` (or `portable.flag`) next to `nib.exe`. Settings then live in `nib-data\` next to the exe instead of `%APPDATA%\Nib`.

5. Optional, Nib as the default editor for code and text files: `nib --associate` (or Help > Default Editor for Code Files…). See "Default editor" below.

No registry or file outside the folder is touched unless you run step 3 or 5.

## Default editor

`nib --associate` writes, under `HKCU` only (no admin): a ProgID `Nib.<ext>` per type (open command = this `nib.exe`), the type's `OpenWithProgids`, `Applications\nib.exe` and `Software\Nib\Capabilities` + `RegisteredApplications` (so Settings > Default apps lists Nib), and the per-user default of each type (an earlier per-user value is saved in `HKCU\Software\Nib\Previous` and put back by `--unassociate`). The list is `TYPES` in `crates/nib/src/assoc.rs`.

What double-click does afterwards is Windows' decision, and Nib does not work around it:
- a type no other app claims opens in Nib at once;
- a type several apps claim shows Windows' "Select an app" box once (pick Nib, Always), after which it opens in Nib;
- a type you already gave to another app (Windows' `UserChoice`) stays with it until you change it in Settings > Apps > Default apps > Nib (the dialog's "Open Windows Settings" button) or with Open with > Always;
- never taken: scripts whose registered program runs them (.py, .js, .ps1, .sh, .bat, .cmd, .vbs, .reg...) and browser / Excel / database types (.html, .svg, .csv, .db...); Nib is only added to their Open with list.

`nib --assoc-status` lists each group. Each double-click starts a new Nib window. Moving `nib.exe` breaks the open command: run `nib --associate` again from the new place (or `--unassociate` first).

## Where data is stored

| Mode | Settings | Web server state files |
|---|---|---|
| Installed (default) | `%APPDATA%\Nib\settings.ini` | the same data directory when started from the app; the standalone `nib-web.exe` uses `%LOCALAPPDATA%\Nib` unless `NIB_DATA_DIR` is set (not verified for every launch path) |
| Portable (marker file next to exe) | `<exe folder>\nib-data\settings.ini` | `<exe folder>\nib-data\` |

The downloaded Git lives in `nib-git\` next to the exe (or `%LOCALAPPDATA%\Nib\git`).

Settings hold window size, sidebar width, theme, file-list columns, blame toggles and search include/exclude. Server state files contain the bearer token and are restricted to your user account. The WebView2 preview uses a temporary data folder.

## Uninstall

1. `nib uninstall` (asks first; `--yes` for scripts) removes everything nib created or downloaded:
   - the right-click entry (Windows 11 package, `nib-shell\` and classic keys), the PATH entry and the default-editor file types (`--force`: also a registration owned by another copy);
   - running web servers (stopped);
   - the portable Git (`nib-git\`, `%LOCALAPPDATA%\Nib\git`) and the `nib.portable` / `portable.flag` marker;
   - in `%APPDATA%\Nib`, `%LOCALAPPDATA%\Nib` and `nib-data\`: `settings.ini`, server state files, arm-code files and `audit.log`, then the folder when it is empty. A file nib did not write is kept and reported;
   - WebView2 temp folders of closed nib windows.
   Git installed with winget is kept (other programs may use it); the command prints `winget uninstall --id Git.Git -e`. `nib --purge` and Help > Delete all data do the same without the question.
2. Delete `nib.exe`. Nothing else is left.

`nib --uninstall-menu` alone removes only the right-click entry, the PATH entry and the file types.

Individual pieces: `nib --remove-path`, `nib --uninstall-menu`, `nib --unassociate`. In the app: hamburger menu > Help > Remove right-click menu / Remove from PATH / Delete all data.

## Build from source

Requirements: Windows, the Rust toolchain named in `rust-toolchain.toml` (rustup installs it automatically), a C compiler for the bundled SQLite (MSVC build tools), git.

```
cargo build --release --workspace
```

Outputs in `target\release\`: `nib.exe` (use this), `nib-web.exe`, `nib_shell.dll`, `nib_menu.exe`. `crates/nib/build.rs` also builds `nib-shell` in a nested cargo run with `--locked --offline`, so dependencies must already be fetched (run one normal `cargo fetch` or build first). Release profile: fat LTO, one codegen unit, panic abort, symbols stripped.

Optional heavy grammars: `cargo build --release -p nib --features grammar-sql,grammar-cpp,grammar-csharp`.

Tests: `cargo test --workspace`. The hidden `testhooks` feature (`--features testhooks`) adds scripted UI hooks for E2E tests and is off in release.

## Packaging gaps

Honest list of what does not exist yet:

- No installer (MSI, MSIX, NSIS, winget, scoop). Installation is "unzip, run `nib --install-menu`".
- The exe is not code-signed. SmartScreen may warn on first run of a downloaded copy.
- No auto-update.
- The exe version is 0.1.0 and no changelog exists.
- `crates/nib/pkg/AppxManifest.xml` is a sparse-package template for the shell menu only; it is not an app package.
