# Nib

A small, fast, native Windows editor for one job: opening a project quickly so a human can review what an AI agent did.

Vietnamese version: [README.vi.md](README.vi.md). More detail: [docs/install.md](docs/install.md), [docs/architecture.md](docs/architecture.md), [docs/web-remote.md](docs/web-remote.md).

Version 0.1.0 (pre-release). Windows 10/11, x64.

## Why

Coding agents now write most of the code. The human's work has moved from typing to reviewing: open the repository, read files, look at the diff, keep the good hunks, throw away the bad ones. A full IDE is a heavy tool for that. It loads extensions, indexes the project, starts language servers, and takes seconds to open.

Nib is built for the review loop only:

- Open a folder or file and see it almost immediately. Files are memory-mapped, so very large files open without being read in full.
- Read text with syntax colours, search, and look at git changes.
- Accept or discard changes at file, hunk or line level (stage / unstage / reject).
- Review from a phone through the web view when you are away from the desk: diffs with syntax colours, stage / commit, and merge conflicts (keep ours / theirs / both).
- One native executable written in Rust with GPUI. No Electron, no extension host.

Non-goals (deliberately not built, and not planned):

- Running or debugging code. There is no run button, debugger or task runner.
- Extensions or plugins.
- Language servers: no completion, no go-to-definition, no diagnostics, no refactoring.
- Being a daily IDE or a VS Code replacement. Editing exists (typing, undo, find/replace, save) but is basic.
- Cross-platform support. Windows only today (the terminal uses ConPTY, the HTML preview uses WebView2, the shell menu is a Windows COM handler).
- Git operations beyond review: no commit, push, pull, branch or merge UI. Staging, unstaging, rejecting and discarding only (plus a 3-way merge view for conflicted files).

## Features

Viewing and editing
- Memory-mapped read-only view for large files with a parallel, sparse line index; editing uses a rope buffer with undo/redo and atomic save. Conflict detection when the file changed on disk.
- Find / replace in file (case, word, regex, preserve case), find in files with include/exclude globs and .gitignore awareness, go to line.
- Tabs, with the tab strip in the title bar. The strip scrolls horizontally when full and never covers the window buttons. Ctrl+P (or the chevron at the end of the strip) opens a searchable list of open tabs, plus project files when a folder is open.
- Multi-pane: up to 3 horizontal editor panes (split, focus, join).
- Light, dark or system theme (VS Code Dark Modern / Light Modern palettes). The Dark Modern syntax colours are being aligned in the current round.
- Status bar language override: pick the language mode for a file by hand.

Syntax highlighting
- tree-sitter grammars for Rust, JavaScript, TypeScript, TSX, JSON, Python, Go, C, Java, HTML, CSS, Bash, PowerShell, PHP, Ruby, Lua, YAML, TOML, Markdown, Dockerfile, XML, INI. Files over 1 MB use a lighter lexer. SQL, C++ and C# use the built-in lexer unless the exe is built with the `grammar-sql`, `grammar-cpp`, `grammar-csharp` features (each adds 5 to 9.5 MB).

File tree
- Lazy tree (one directory level per expand, no recursive scan), file and folder icons by extension and special folder names, git status colours and badges.
- Context menu: Open, Open to the Side, Reveal in File Explorer, Select for Compare / Compare with Selected, Copy Path, Copy Relative Path, Rename (F2), Delete (to the Recycle Bin), New File, New Folder, Find in Folder, Open in Integrated Terminal.

Git change review
- Changes list in the sidebar; split or unified diff per file, showing the changes (gaps expand on click) or the full file. Right-click an entry: open changes or file, Reveal in Files (switches to the file tree with the folders opened), stage, discard.
- Stage / unstage / reject a selection of lines, stage all / unstage all, discard a file (with confirmation).
- 3-way merge view (ours | result | theirs) for conflicts.
- Blame like GitLens: inline blame on the current line, optional blame gutter, hover card with commit details. Runs off the UI thread, only in repositories you have trusted.
- Compare any two files, inside or outside a repository.
- Git is called through the git CLI, with repository config neutralised (no fsmonitor, external diff, textconv, hooks or pager).

Previews
- Markdown (rendered natively), with Mermaid fences.
- HTML in an embedded WebView2 (network blocked, scripts off by default).
- Mermaid diagrams (`.mmd`, `.mermaid`, md fences).
- Images (fit, zoom, pan, transparency checkerboard), SQLite databases (read-only: tables, paged grid, schema, read-only query), CSV / TSV grid, JSON / JSONC / JSONL / YAML / TOML as a collapsible tree.

Terminal
- Integrated terminal panel (ConPTY, Ctrl+`), wakes only on output; "Open in Integrated Terminal" from the folder menu.
- Several terminals: tabs (`+`, Ctrl+Shift+`, Ctrl+Tab to cycle) and split panes side by side in one tab (`◫`, Ctrl+Shift+5). Click a pane to focus it. Right-click copies the selection, or pastes when nothing is selected (also Ctrl+Shift+C / Ctrl+Shift+V, Shift+Insert).

Windows integration
- Right-click "Open with Nib" on files and "Open folder in Nib" on folders (Windows 11 top-level menu, classic menu fallback).
- Optional PATH entry for the current user (no admin).
- Default editor: `nib --associate` or Help > Default Editor for Code Files… registers about 120 code and text types so double-click opens them in Nib (per user, no admin, `--unassociate` undoes it and restores earlier defaults). Windows keeps the last word: a type you gave to another app, or one several apps claim, is switched by you in Settings > Default apps > Nib or the one-time "Select an app" box. Scripts that run on double-click (.py, .js, .ps1, .bat...) and browser/Excel types stay where they are; Nib is in their Open with list.

Web view (for agents and phones)
- `nib serve`, `nib preview`, `nib changes`: a web UI over a token-protected server (`--read-only` for view only). See [docs/web-remote.md](docs/web-remote.md).

## Keyboard shortcuts

| Key | Action |
|---|---|
| Ctrl+S | Save |
| Ctrl+W | Close tab |
| Ctrl+F / Ctrl+H | Find / Replace |
| Ctrl+Shift+F | Find in files |
| F3 / Shift+F3 | Next / previous match |
| Alt+C / Alt+W / Alt+R / Alt+P (in find box) | Case / whole word / regex / preserve case |
| Ctrl+G | Go to line |
| Ctrl+\ | Split editor right |
| Ctrl+1, 2, 3 | Focus pane 1, 2, 3 |
| Ctrl+K then Ctrl+Left / Right | Focus previous / next pane |
| Ctrl+` | Show / hide terminal |
| Ctrl+Shift+` / Ctrl+Shift+5 | New terminal tab / split the terminal |
| Ctrl+A, C, X, V, Z, Y (Ctrl+Shift+Z) | Select all, copy, cut, paste, undo, redo |
| F2 / Del (in the tree) | Rename / delete |
| Alt+F, E, V, G, T, H | Open the File, Edit, View, Git, Terminal, Help menu |
| + / - / 0 / 1 (image tab) | Zoom in / out / fit / 100% |
| Ctrl+P | Go to tab / file (search open tabs and project files) |

## Quick start

1. Download `nib-<version>-windows-x64.zip` from the GitHub Releases page (check it against the `.sha256` file), unzip it, or build from source. `nib.exe` is one self-contained file; see [docs/install.md](docs/install.md).
2. Run it, then File > Open Folder. Or from a terminal: `nib C:\path\to\project`.
3. Optional: `nib --install-menu --add-to-path` for the right-click entry and `nib` on PATH.

Build from source:

```
cargo build --release --workspace
```

The toolchain is pinned in `rust-toolchain.toml`. Output: `target\release\nib.exe`.

## Linux / macOS

Releases also carry `nib-<version>-linux-x64.tar.gz` (`nib`, `nib-web`, `nib.desktop`, `nib.png`) and, for macOS, `nib-<version>-macos-arm64-app.zip` / `macos-x64-app.zip` (`Nib.app`) plus bare-binary `.tar.gz` files. Check each against its `.sha256`.

- Linux: needs glibc 2.35 or newer (Ubuntu 22.04, Debian 12 or newer), a GPU/Vulkan or GL driver and the runtime packages `libxcb1 libxkbcommon0 libxkbcommon-x11-0` (`nib-web` needs none of them). Unpack, run `./nib`. `nib --associate` writes `~/.local/share/applications/nib.desktop` (and the icon) and sets Nib as the default editor via `xdg-mime`; `nib uninstall` undoes it. Git must be on PATH (`nib setup git` prints the install command). Building needs: `build-essential pkg-config clang cmake libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev libx11-xcb-dev libwayland-dev libfontconfig-dev libfreetype-dev libssl-dev libzstd-dev` (Ubuntu/Debian names), then `cargo build --release -p nib -p nib-web`.
- macOS: unzip `Nib.app` and move it to Applications. The build is unsigned and not notarized: right-click > Open the first time, or `xattr -dr com.apple.quarantine Nib.app`. Settings and data live in `~/Library/Application Support/Nib`. Build from source: `cargo build --release -p nib -p nib-web`.
- Shortcuts: on macOS use Cmd where this page says Ctrl (Cmd+Q quits). The terminal keeps the real Ctrl.
- Not available outside Windows: the Explorer right-click menu, Add to PATH (put `nib` somewhere on PATH yourself), and the embedded HTML/Mermaid preview (HTML opens in the browser; Mermaid shows a note). Default editor: Linux via `nib --associate`; on macOS use Finder > Get Info > Open with > Change All.
- Files go to the Trash through `gio trash` / `trash-put` (Linux) or Finder (macOS); if none is available Nib refuses instead of deleting for good.
- The macOS build has not been run by the author yet; it is built and tested by GitHub Actions only.

## Review workflow

1. Let the agent finish. Open the project in Nib (right-click the folder, or `nib .`).
2. Switch the sidebar to Changes. Click a file to open its diff (Changes / Full file at the top switches between the changed parts and the whole file).
3. Read each hunk. Select lines and Stage selection to accept them, or Reject selection to discard them. Use Stage all to accept everything, or Discard file to drop a file's unstaged edits.
4. Use blame to see which lines are committed history and which are uncommitted.
5. Use Compare to diff two arbitrary files, for example an agent's generated output against a reference.
6. Commit with your usual git tool; Nib does not commit.

From an agent or script, `nib changes` and `nib preview` hand you a link for the same review in a browser, including on a phone.

## Command line

```
nib [PATH...]                       open files/folders in the editor
nib serve [PATH...] [options]       start the web view (default: current folder, 127.0.0.1)
nib preview PATH [--line N] [--diff] [--changes] [--json]
nib changes [DIR] [--json]          link to the git changes review of DIR
nib status [--json]                 list running servers
nib stop [--port N]                 stop servers (also: nib serve --stop)
nib setup git [--winget | --status] get git when the PC has none (portable MinGit next to nib.exe)
nib uninstall [--yes]               remove menu, PATH entry and every file nib made; only nib.exe stays
nib --version | help
serve options: --addr IP  --port N  --lan  --tailscale  --ttl 8h  --idle-timeout D  --background  --json
               --token T  --allow-secrets-files  --trust-git  --log FILE
nib --install-menu | --uninstall-menu | --purge | --status
nib --add-to-path | --remove-path | --path-status
nib --associate | --unassociate [--force] | --assoc-status
```

Exit codes: 0 ok, 1 error, 2 usage. Machine-readable output: add `--json`.

### Agent snippet

Paste into AGENTS.md or CLAUDE.md:

```
## Showing the human what to review
Nib is installed. Do not paste long diffs into chat. Give the human a link instead.
Full recipes: run `nib help agents` (or `nib agents`).
- Changed files for review:   nib changes --json
- A specific file and line:   nib preview path/to/file --line 42 --json
- A specific file's diff:     nib preview path/to/file --diff --json
Each command prints one JSON line with a "url" field (it starts a loopback server if none runs).
Show that url to the human. The server expires after 8 hours. Add --read-only when the human only wants to look.
Human on a phone / another device: add --tailscale to the same command (127.0.0.1 links only work on this PC).
Stop it when finished: nib stop
Never print or log the token part of the url (?t=...) anywhere except to the human who asked.
```

## License

MIT, see [LICENSE](LICENSE). Bundled third-party assets keep their own licenses (file icons: `assets/fileicons/THIRD-PARTY-NOTICES.md`; Mermaid: `crates/nib-web/assets/vendor/LICENSE-mermaid`).

## Known limitations

- Windows 10/11 x64 is the main target. Linux (x86_64) and macOS builds exist (see "Linux / macOS"); macOS is untested by hand.
- No installer and no signed binary yet; releases are portable zips with a SHA256 checksum. See "Packaging gaps" in [docs/install.md](docs/install.md). Unsigned exes may trigger SmartScreen.
- The Windows 11 top-level right-click entry needs Developer Mode on (no admin, no certificate). Without it, or on Windows 10, Nib falls back to the classic menu (under "Show more options" on Windows 11).
- HTML and Mermaid preview in the desktop app need the WebView2 runtime. Without it, those previews report it is unavailable; everything else still works.
- The C runtime is linked statically (`.cargo/config.toml`), so no Visual C++ Redistributable is needed.
- Basic editor: no multi-cursor, no code folding, no completion, no LSP, no spell check.
- Tree-sitter highlighting is limited to files of 1 MB or less; larger files use a simpler lexer.
- Write mode (stage, unstage, discard, commit, edit text files, resolve merge conflicts; never a terminal) is on by default for `nib serve` on localhost and `--tailscale` (`nib preview` / `nib changes` links are read-only unless `--allow-edit`); `--read-only` turns it off and `--lan` is always read-only. The browser must press "Enable editing" and type the arm code that the server prints (`EDIT ENABLED - arm code: XXXX-XXXX`, also in `arm-code-<port>.txt` in the Nib data folder); the code is never sent over HTTP, so the url token alone can only read. With `--tailscale`, your own Tailscale devices (same user per `tailscale whois`, not tagged or shared) need no code, for 30 min without a change / 8 h at most; anyone else needs the code. With the code: 15 min idle, 60 min max from the first arm, one armed session at a time. Every write is logged as a JSON line in `audit.log` in the Nib data folder. `--lan` is plain HTTP.
- Git features need git. A PC without it: the app offers to download portable Git (official MinGit, SHA-256 checked) into `nib-git\` next to `nib.exe`, or Help > Get Git…, or `nib setup git`; winget (system-wide Git for Windows) is the fallback. Blame and write operations work only in repositories you have marked as trusted in the app.
- Right-click menu, PATH, default editor and "Delete all data" operations touch the registry and user PATH; they are reversible with the matching `--uninstall-menu`, `--remove-path`, `--unassociate` commands. `nib uninstall` (same as "Delete all data", `--purge`) removes all of it plus every file nib created or downloaded, so only `nib.exe` is left.
- Tests were mostly automated plus screenshots on one machine (Windows 11 build 26300). Several dialogs and light-theme screens have not been checked by hand.
