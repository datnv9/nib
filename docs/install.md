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
- `git` on PATH for the Changes, diff and blame features.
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

No registry or file outside the folder is touched unless you run step 3.

## Where data is stored

| Mode | Settings | Web server state files |
|---|---|---|
| Installed (default) | `%APPDATA%\Nib\settings.ini` | the same data directory when started from the app; the standalone `nib-web.exe` uses `%LOCALAPPDATA%\Nib` unless `NIB_DATA_DIR` is set (not verified for every launch path) |
| Portable (marker file next to exe) | `<exe folder>\nib-data\settings.ini` | `<exe folder>\nib-data\` |

Settings hold window size, sidebar width, theme, file-list columns, blame toggles and search include/exclude. Server state files contain the bearer token and are restricted to your user account. The WebView2 preview uses a temporary data folder.

## Uninstall

1. `nib --uninstall-menu` removes the right-click entry (both the Windows 11 package and classic keys) and the PATH entry. Add `--force` to remove a registration owned by another copy.
2. `nib --purge` does the above and also deletes `settings.ini` and its folder (only our file, only an empty folder). It prints a reminder that the exe itself must be deleted by you.
3. Delete `nib.exe` (and `nib-shell\` if it is still there).

Individual pieces: `nib --remove-path`, `nib --uninstall-menu`. In the app: hamburger menu > Help > Remove right-click menu / Remove from PATH / Delete all data.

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
