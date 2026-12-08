# Nib: notes for agents working on this repository

## Build and test
- Build: `cargo build --release` (a separate `CARGO_TARGET_DIR`, e.g. `target-build`, keeps a running `nib.exe` from blocking test builds; on a PC short of memory add `-j 2`, fat LTO links are heavy) (if `nib.exe` is open, the final copy fails with "failed to remove file"; the compile itself is fine).
- Tests: `cargo test --release -p nib -p nib-hl -p nib-web`. UI scripting (`--script=...`, `cmp:A|B` opens a compare tab) needs `--features testhooks`; inside `--script` use forward slashes in paths (`\t`, `\n` are escapes).
- Files keep their own line endings (some CRLF, some LF). Edit without converting them; check `git diff --stat` after scripted edits.

## Desktop and web must stay in step (checked on every UI change)
Nib has two front ends over the same data: the GPUI desktop app (`crates/nib`) and the browser view (`crates/nib-web`, `assets/app.js` + `app.css`, used on phones). A change to how code, diffs, compare or changes look or behave is not done until both are done and both are checked:
- Syntax highlighting comes only from `crates/nib-hl`. Desktop: `hl.rs` (editor) and `review::syntax_for` (diff/compare tabs). Web: `nib-web/src/synhl.rs` sends `hl` spans in `/api/file`, `/api/diff`, `/api/compare`; `app.js paint()` draws them; token colours in `app.css` (`--tok-*`) equal `theme.rs` dark()/light(). Never add a second highlighter in JS or elsewhere.
- Verify both: desktop by a screenshot of a diff and a compare tab (dark and light); web by a Playwright screenshot with an iPhone profile of `#/diff/...`, `#/changes/...` and `#/file/...` (dark and light), and count the `.t-*` spans.
- Merge conflicts: one model, `nib-web/src/merge3.rs` (parse, choices, result text), used by the desktop merge view (`merge.rs`, rows coloured by the tab's `Hl`) and the web conflict view (`conflict.rs` + `/api/resolve`, `app.js conflictView`). Change conflict behaviour there, not in one front end.
- Write mode: on by default for `nib serve` only (`preview`/`changes` read-only unless `--allow-edit`; `--read-only` off; `--lan` always read-only). Arm code everywhere, except owner devices on `--tailscale` (`tailscale whois` at the token swap, `Edit::trust_new_session`; bound to the peer address, 30 min idle / 8 h max). Keep `nib help`, `nib help agents` (`cli.rs AGENTS` = the block in `docs/agents.md`), README and docs/web-remote.md in step when it changes.

## Git binary and uninstall
- Every git spawn goes through `nib_web::gitbin::path()` (desktop `sys::git_path()` too): PATH, install folders, then the portable MinGit Nib downloads to `nib-git\` next to the exe (`nib setup git`, Help > Get Git…, winget fallback). Bump MinGit by changing the pinned version, file names and SHA-256 in `gitbin.rs` from the git-for-windows release.
- `nib uninstall` / `--purge` / Delete all data = `sys::purge_opt` + `nib_web::cleanup::remove_all`. A new file or folder that Nib writes must be added to `cleanup.rs` (`is_nib_file` or `targets`), so uninstall still leaves only the exe.

## Showing the user something
Use the CLI, not long pastes: `nib help agents` prints the recipes (`nib changes --tailscale --json` for a phone review). Details: docs/agents.md, docs/web-remote.md.

## Text input and tooltips
- Typed text comes only through the window input handler (`ime.rs`: WM_CHAR, Unikey/EVKey VK_PACKET letters, IME). The root `on_key_down` skips plain printable keys (`Nib::char_comes_as_text`) and `ime.rs` feeds them back through `Nib::key` one character at a time. Do not add another `on_key_down` listener that inserts `key_char` (route keys through `Nib::key`), or every letter is typed twice; a field that ignores the input handler loses Vietnamese letters.
- Every control has a tooltip: desktop `.tooltip(tip("..."))` (`main.rs`, needs an `.id(..)`; helpers `menu_tip`, `status_tip`); web `title` set by `autoTitle()` from the `TIPS` map in `app.js`. A new control gets one too, with the same wording on both front ends.
