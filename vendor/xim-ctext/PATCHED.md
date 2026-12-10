# xim-ctext 0.3.0 (patched copy)

Copied from crates.io `xim-ctext` 0.3.0 (MIT, by Riey, https://github.com/Riey/xim-rs), used through
`[patch.crates-io]` in the workspace `Cargo.toml`. It is the COMPOUND_TEXT decoder behind `zed-xim`
(GPUI's X11 input method client).

Why: `zed-xim` does `compound_text_to_utf8(..).expect("Encoding Error")` on preedit and commit text,
and the decoder treated text without escapes as UTF-8 only. ibus over XIM sends plain ISO 8859-1
(the COMPOUND_TEXT default: GL = ASCII, GR = ISO 8859-1), e.g. "Tiê" = [84, 105, 234], so Nib aborted
(release builds use panic = "abort") while typing Vietnamese with ibus-unikey on X11.

Changes (`src/lib.rs`, `Cargo.toml`):
- `compound_text_to_utf8` never returns an error: it calls the new `compound_text_to_utf8_strict` and,
  on failure, logs a warning once per process (new `log` dependency, already in the tree) and returns lossy
  text; inside an `ESC % G` segment the lossy text is UTF-8 (`from_utf8_lossy`), elsewhere UTF-8 else Latin-1.
- Strict decoder: no escape = valid UTF-8 as is (some IMs send that), else ISO 8859-1. This UTF-8-first
  heuristic is deliberate: valid UTF-8 containing high bytes is almost never real Latin-1 text (e.g. "Ã©" vs
  "é"), whereas ibus/fcitx that skip the escape do send UTF-8; the rare Latin-1 text that happens to be valid UTF-8
  is misread, accepted; `ESC % G` ... `ESC % @`
  UTF-8 (a missing terminator no longer panics on `split_at`); `ESC ( B` / `ESC - A` back to the defaults;
  ISO-2022-JP unchanged; anything else is an error (then lossy).
- Unit tests for [84, 105, 234], escaped UTF-8 and malformed input. `Cargo.lock` is not shipped.

Upstream: no issue filed (zed-xim is the Zed fork of xim-rs; the `expect` calls are in its `client.rs`).

Remove this folder and the `[patch.crates-io]` entry once `zed-xim`/`xim-ctext` decode Latin-1 and stop
panicking (check ibus-unikey over X11, see .claude/task-briefs/port-unix/R1.md).
