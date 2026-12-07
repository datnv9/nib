# nib-web feature matrix (read-only browser view of a workspace)

| Area | Status |
|---|---|
| Browse file tree (git status badges) | kept |
| View text with paging, encodings, line deep links | kept |
| Markdown / HTML (sanitised JSON blocks, no scripts) / image / SVG (sandboxed) preview | kept |
| SQLite browse + read-only query | kept |
| Search (literal/regex, .gitignore aware) | kept |
| Git changes, diff, log, commit view | kept |
| Compare two files | kept |
| Terminal, rename/delete/new | off |
| Edit text file, stage/unstage, discard, commit, resolve merge conflicts | on by default for `nib serve` on loopback/Tailscale; preview/changes links read-only unless `--allow-edit` (`--read-only` turns it off; LAN is always read-only). Armed per session with a console-only arm code, one armed session at a time; with `--tailscale` the owner's own devices (tailscale whois: same user, not tagged/shared) need no code, bound to their address, 30 min idle / 8 h max. Always: cookie session + CSRF, rate limits, JSON audit log |
| Install/settings, reveal in explorer, open-with | off |

Security: token or session cookie, Host allow-list, Origin checks on POST, path confinement (no symlinks/junctions/ADS), secrets blocklist, hardened git CLI, request limits. `.git` is never served.

Hardening round R3-web-fix: git filter drivers neutralised and submodules ignored; only commit hashes accepted (resolved to full hash); per-port session cookie `nibsid_<port>`; lockout throttles wrong guesses only (valid token still accepted; stale cookies are cleared, not counted); per-IP connection cap (4, loopback 16), 3 s head deadline, no keep-alive, no body read before auth; extended secrets blocklist (cloud/CI/keystore files and multi-component paths); SVG served with a strict CSP; SQLite length/heap limits; `/health` returns an instance nonce that `stop` verifies; state file ACL restricted to the current user.

## Sandboxed frames (R4)
| Feature | Web | Notes |
|---|---|---|
| Mermaid diagrams (md fences, .mmd/.mermaid) | kept | `/frame/<cap>/mermaid` iframe, opaque origin, connect-src none, vendored mermaid 12.4.1 |
| HTML preview | kept | `/htmlframe/<cap>/...` iframe, scripts off unless "Run scripts" is confirmed (isolated sandbox, no access to your files or session; outbound traffic such as navigation, WebRTC or DNS prefetch cannot be guaranteed absent), folder subtree only; "Simplified view" = old renderer; no "open raw" |
