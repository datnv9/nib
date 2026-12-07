# Web view and remote review

`nib serve` starts a web server so someone (an agent, a colleague, you on a phone) can review a folder in a browser. It is part of `nib.exe`; the same code is also available as the headless `nib-web.exe`.

## What it shows

Kept: file tree with git status badges, text view with paging, encodings and line deep links, Markdown, HTML (sanitised, scripts off unless confirmed), images and SVG (sandboxed), SQLite browse and read-only query, search (literal or regex, .gitignore aware), git changes (each with Full file and Show in Files), diff (context lines or the full file), log and commit view, compare two files, Mermaid diagrams.

Off on the web: terminal, rename/delete/new, install and settings, reveal in explorer, open-with. Editing, saving and git writes (stage, discard, commit, resolve conflicts) exist only in write mode (see Edit mode below).

## Commands

```
nib serve [PATH...] [options]     start (default: current folder, 127.0.0.1, random port)
nib preview PATH [--line N] [--diff] [--changes] [--json] [--open-browser]
                                  print a deep link; reuses a running server that covers PATH, else starts one
nib changes [DIR] [--json] [--open-browser]
nib serve --status [--json]       (also: nib status)
nib serve --stop [--port N]       (also: nib stop)
```

Options: `--addr IP`, `--port N` (0 = random), `--lan` (0.0.0.0, plain HTTP), `--tailscale` (only the Tailscale IPv4 address, preferred), `--token T` (16 to 256 chars of A-Z a-z 0-9 - _, default random 128 bit; also read from the `NIB_WEB_TOKEN` environment variable), `--ttl 8h` (default 8 hours, 0 = never), `--idle-timeout D`, `--background`, `--json`, `--allow-secrets-files`, `--trust-git`, `--log FILE` (never contains tokens).

Output: first line `url: ...`, then `pid: N`. With `--json`, one JSON object containing `url`, `urls`, `addr`, `port`, `token`, `pid`, `roots`, `readonly`, `expires`.

## Review on a phone, step by step

1. Install Tailscale on the PC and on the phone, signed in to the same tailnet.
2. On the PC, in the project folder: `nib serve --tailscale --background`
3. Copy the printed `url:` (it contains `?t=<token>`) to the phone, for example by a note app or a message to yourself. Open it in the phone browser. The token sets a session cookie; later requests use the cookie.
4. Browse Changes, open a diff, read files. Line links work (`nib preview src\a.rs --line 42 --tailscale`).
5. When done: `nib serve --stop`. The server also stops by itself after 8 hours unless you set another `--ttl`.

Without Tailscale, `--lan` works on a trusted network, but it is plain HTTP and the token can be sniffed by anyone on that network. Do not use it on public Wi-Fi.

## Security model

- Token: every request needs a random 128-bit token in the url or the session cookie (`nibsid_<port>`). Comparison is constant time. Wrong guesses are throttled per IP; a valid token is still accepted.
- Binding: 127.0.0.1 by default. Non-loopback addresses print a warning. A Host allow-list rejects unexpected Host headers (DNS rebinding); Origin is checked on POST.
- Write mode is on by default for `nib serve` on loopback and `--tailscale` (see Edit mode below); `nib preview` / `nib changes` links are read-only unless `--allow-edit`; `--read-only` turns it off and `--lan` / other addresses are always read-only: every write endpoint then answers 403 `read-only`. `.git` is never served or written.
- Path confinement: every path is resolved inside the served roots; symlinks, junctions and alternate data streams are refused.
- Secrets hidden: `.env`, keys, credentials, cloud/CI/keystore files and similar paths are not served unless `--allow-secrets-files`.
- Git: only through the CLI with a hardened environment (filter drivers, fsmonitor, external diff, textconv, hooks disabled; submodules ignored; only commit hashes accepted). Repositories owned by another user are skipped unless `--trust-git`. git.exe comes from PATH, the usual install folders or the portable Git of `nib setup git` (see install.md); without any, git views answer with that hint.
- Limits: per-IP connection cap (4, loopback 16), 3 s header deadline, one request per connection, no body read before auth, size caps on every output, SQLite length and memory limits.
- Frames: Mermaid and HTML previews run in sandboxed iframes with an opaque origin, reached by a short-lived memory-only capability URL. HTML scripts are off unless you confirm "Run scripts"; even then the sandbox has no access to your files or session, but outbound traffic from a script cannot be guaranteed absent.
- State file: `nib serve` writes a state file containing the token, with its ACL restricted to the current user (it refuses to store the token if that fails). `/health` returns an instance nonce so `stop` only stops the right server.
- Plain HTTP remains the main residual risk off loopback and Tailscale.

## Desktop webview hardening (HTML preview)

The desktop HTML and Mermaid preview uses WebView2 with: no network (CSP, host-resolver rules and a request filter returning 403), scripts off by default, a temporary data folder, and no startup cost (the runtime is probed on first use).

## Edit mode (default; `--read-only` turns it off)

On by default for `nib serve` on loopback and Tailscale; `nib preview` / `nib changes` start read-only servers unless `--allow-edit` (an agent showing a diff should not hand out write access by accident). Scope: stage / unstage (file or hunk), discard (file or hunk), commit, save a text file, and resolve a merge conflict (`GET /api/conflict` shows ours / base / theirs from the index, parsed by the same `merge3` module as the desktop merge view; `POST /api/resolve {path, choices, stages, expect}` rebuilds the merge on the server, refuses with 409 when the index stages or the working file changed, writes atomically and runs `git add`). There is no terminal and nothing is executed.

- Bind: only on loopback or a Tailscale address (100.64.0.0/10, fd7a:115c:a1e0::/48). `--lan` or `0.0.0.0` fall back to read-only; with an explicit `--allow-edit` they are refused. `--allow-edit --read-only` is an error. The whole CGNAT range counts as Tailscale (other carrier-grade-NAT or VPN networks match too), so `--addr 100.x` prints a warning; `--tailscale` takes the address from `tailscale ip` and is the verified way.
- Owner devices (`--tailscale` servers only): when a browser swaps the link token for its session cookie, the server asks `tailscale whois --json <peer>` and `tailscale status --json`. If the peer belongs to the same Tailscale user as the server, neither node is tagged and the peer is not shared in from another tailnet, that session writes without the arm code: only from that peer address (a cookie replayed from anywhere else, for example by another service on the same host, is not trusted), until 30 minutes pass without a write, and 8 hours at most after the link was opened (then: open the link again, or use the arm code). The check is made once, at the token swap, and audited (`trust-owner-device`); any error (no tailscale, timeout, unknown peer) means "not an owner device". Cookie session, CSRF, Origin, rate limits and the audit log still apply. Every other session (loopback, someone else's device, a tagged / shared node, an expired owner session) needs the arm code, which Tailscale servers have too. The CLI prints `EDIT ENABLED - your own Tailscale devices need no code ...; any other device: arm code XXXX-XXXX`, `--json` has `"noArm": true` and `armCode`.
- Arm code (the second factor): on start the server makes a random 8 symbol code (32 unambiguous symbols, 40 bits), keeps it in memory and prints `EDIT ENABLED - arm code: XXXX-XXXX` on its console / CLI output (`nib serve`, `--json` has `armCode`, `nib status`). It is also written to `arm-code-<port>.txt` in the Nib data folder with an owner-only ACL (same mechanism as the token state file) and deleted when the server stops. No HTTP endpoint ever returns it. A person who opens the page asks the agent or the CLI for the code ("ask your agent for the code").
- Arming: the page shows a "Read-only" banner with "Enable editing". After a confirm the page asks for the code (an input without autofill) and sends `POST /api/arm {code}`. The code is compared in constant time. 5 wrong codes in a browser session lock that session for 5 minutes; 20 wrong codes across all sessions lock arming for everybody for 15 minutes (even the right code is refused while locked). Failed attempts are audited (at most 10 lines a minute). An armed session expires after 15 minutes of inactivity (each valid write extends it) and 60 minutes at most, counted from the FIRST arm of that browser session (re-arming does not reset it; a fresh session needs the link and the code again). Only one session is armed at a time: arming another disarms the previous one. Arm and disarm are limited to 10 a minute per session. The banner shows a countdown and a Disarm button. A server restart disarms everything and makes a new code. Arming state is per session and held in memory.
- Every write: POST with JSON, session cookie (a bearer token is not enough), a per-session `X-Nib-CSRF` header, matching Origin/Host, body up to 2 MB, at most 30 writes per minute per session and 120 per minute across all sessions. A request counts against the quota (and extends the idle window) only once its body parsed; a malformed request neither costs quota nor keeps a session armed.
- Hunks and git settings: the diff used to rebuild a hunk is produced with fixed `a/` `b/` prefixes and no `diff.relative` (user config such as `diff.noprefix`, `diff.relative`, `diff.mnemonicPrefix` cannot change the paths), `git apply -p1` is used, and before applying, the header must name exactly the expected repo path or the operation is refused.
- Files with a git filter (`.gitattributes` `filter=...`, e.g. LFS) are never staged, discarded or saved from the web (the server runs git with filters off). Staging refuses files over 5 MB (smaller binaries are allowed) and leftover `.*.nibsave-*.tmp` files.
- Paths: same confinement and secrets blocklist as reading; no symlink or junction escape; never inside `.git/`; files over 1 MB (hard limit 5 MB) and binary or UTF-16 files cannot be edited.
- Save: atomic temp file + rename in the same folder (created owner-only on unix and given the original permissions before the rename; on Windows hidden/system attributes are kept but a custom ACL, owner or alternate data streams are not: the new file inherits the folder's ACL; leftover temp files older than a minute are swept), BOM and CRLF kept, 409 if the file changed since it was opened (`expect_hash`). Discard needs `confirm:true` and the current file hash, and the UI asks twice.
- Hunks: the server rebuilds the patch from the current diff by index and hash. Patch text from the browser is never applied.
- Commit: no hooks (`core.hooksPath` off, `--no-verify`), no GPG, author from your git config (refused if missing), staged secrets files are refused.
- Audit: `audit.log` in the Nib data folder gets one JSON line per write (`ts`, `ip`, `op`, `detail` / `result`; never content). All fields are JSON-escaped and control, bidi and U+2028/2029 characters are written as `\uXXXX`, so a file name cannot forge or hide a line.

Residual risks:
- `--tailscale` servers: the url token plus one of YOUR devices can write without a code. Anyone else on the tailnet who gets the link (another user, a tagged or shared node) only reads until they have the arm code. Someone who controls one of your devices (malware on your phone, an unlocked phone) can write; the 30 min idle / 8 h limits bound that. Writing files is close to running code (a build script edited from the web runs on the next build), so use `--read-only` when you only want to look and `nib stop` when done.
- The url token alone cannot write: it gives read access only. A leaked token or session cookie (for example a cookie sent to another service on the same host, since cookies do not isolate by port) now yields read access, not write access. Write access needs the arm code, which only someone who can read the server console or the owner-only state file (your user account, your agent) has. Someone who can read your state folder can already read the token, so treat that folder as secret.
- The code is 40 bits; the lockouts (5 per session, 20 global per 15 minutes) make guessing impractical, but a determined local attacker with a session can still cause a 15 minute denial of arming.
- Once armed, anyone using that browser session (another tab, another person on the same browser profile) can write until it expires or you press Disarm.
- Path checks run before the operation and again right before the rename / delete; a folder swapped for a link in the microseconds between the last check and the operation is not excluded (std offers no handle-relative rename or delete). Needs write access to the served tree.
- The Tailscale address check accepts the whole 100.64.0.0/10 range.
- `--lan` is plain HTTP and always read-only (refused with `--allow-edit`). Use it on a trusted Tailscale network and stop the server when done.
