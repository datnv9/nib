# gpui-pre-macos 0.3.15 (patched copy)

Copied from crates.io `gpui-pre-macos` 0.3.15 (Apache-2.0, see LICENSE-APACHE; `.cargo-ok` and the registry
`Cargo.lock` dropped), used through `[patch.crates-io]` in the workspace `Cargo.toml`. It is only compiled on
macOS (`#![cfg(target_os = "macos")]`, target-gated dependency of gpui-pre-platform), so it is inert on Windows/Linux.

Why: the app delegate only implements `applicationWillTerminate:`, which cannot veto. Quit from the Dock, the app
menu, logout or shutdown therefore killed Nib with unsaved tabs, while the window close button (`on_window_should_close`)
and Nib's own Cmd+Q asked first.

Changes (`src/platform.rs`, `src/gpui_macos.rs`, all marked `NIB PATCH`):
- New `pub fn on_should_terminate(Box<dyn FnMut()>)` (re-exported from the crate root; thread-local, main thread only).
- New delegate method `applicationShouldTerminate:` (`should_terminate`): with a handler registered and no real quit in
  progress it returns NSTerminateCancel (0) and schedules the handler on the main queue (never re-entrantly inside the
  delegate call); otherwise NSTerminateNow (1), so behaviour is unchanged for apps that register no handler.
- `Platform::quit` (what `App::quit()` / `cx.quit()` calls) sets a static `TERMINATE_ALLOWED` before `[NSApp terminate:]`,
  so a real quit bypasses the veto.
- Nib (`crates/nib/src/main.rs`, cfg macos) registers the handler: activate the window, run `should_close` (shows the
  unsaved-tabs prompt), and `cx.quit()` when nothing is dirty / the user chooses Save all or Don't save.
  `crates/nib/Cargo.toml` has a macOS-only dependency on `gpui-pre-macos` (lib name `gpui_macos`) for the call.

Known limit: on logout/shutdown the cancelled terminate aborts that logout (the usual behaviour of apps that ask
about unsaved work); we do not use NSTerminateLater.

Upstream: no `applicationShouldTerminate` in gpui-pre 0.3.15 (grep of all gpui-pre crates); no upstream issue found or
filed (outward-facing, owner's call). Upstream crate: zed-industries/zed `crates/gpui_macos`.

Remove this folder, the `[patch.crates-io]` entry, the Nib macOS dependency and `on_should_terminate` call once gpui
offers a quit veto (then use it), or when gpui-kit moves off gpui-pre 0.3.15.
