# gpui-pre-macos 0.3.15 (patched copy)

Copied from crates.io `gpui-pre-macos` 0.3.15 (Apache-2.0, see LICENSE-APACHE; `.cargo-ok` and the registry
`Cargo.lock` dropped), used through `[patch.crates-io]` in the workspace `Cargo.toml`. It is only compiled on
macOS (`#![cfg(target_os = "macos")]`, target-gated dependency of gpui-pre-platform), so it is inert on Windows/Linux.

Why: the app delegate only implements `applicationWillTerminate:`, which cannot veto. Quit from the Dock, the app
menu, logout or shutdown therefore killed Nib with unsaved tabs, while the window close button (`on_window_should_close`)
and Nib's own Cmd+Q asked first.

Changes (`src/platform.rs`, `src/gpui_macos.rs`, all marked `NIB PATCH`):
- New `pub fn on_should_terminate(Box<dyn FnMut()>)` (re-exported from the crate root; thread-local, main thread only).
- New `pub fn set_quit_needs_confirm(bool)` (AtomicBool, any thread): the app keeps it true while something is unsaved.
- New delegate method `applicationShouldTerminate:` (`should_terminate`): returns NSTerminateNow (1) unless a handler
  is registered, no real quit is in progress AND `set_quit_needs_confirm(true)`; only then it returns NSTerminateCancel
  (0) and schedules the handler on the main queue (never re-entrantly inside the delegate call). So logout / shutdown
  proceeds when nothing is unsaved, and apps that register no handler are unchanged.
- A separate `REGISTERED` flag stays true while the handler is taken out to run, so a terminate request arriving then
  is still cancelled; a handler re-registered from inside the call is not overwritten when the old one is restored.
  The handler call is wrapped in `catch_unwind`; on panic the app stays alive and an error is logged.
- `Platform::quit` (what `App::quit()` / `cx.quit()` calls) sets a static `TERMINATE_ALLOWED` before `[NSApp terminate:]`,
  so a real quit bypasses the veto.
- Nib (`crates/nib/src/main.rs`, cfg macos) registers the handler: activate the window, run `should_close` (shows the
  unsaved-tabs prompt), and `cx.quit()` when nothing is dirty / the user chooses Save all or Don't save; if the main
  view is gone it quits. `Nib::render` updates `set_quit_needs_confirm` from the tabs' dirty state (every edit/save repaints).
  `crates/nib/Cargo.toml` has a macOS-only dependency on `gpui-pre-macos` (lib name `gpui_macos`) for the call.

Behaviour: logout/shutdown with nothing unsaved proceeds. With unsaved tabs the terminate is cancelled (aborting that
logout, as apps that ask about unsaved work do) and the prompt is shown; we do not use NSTerminateLater.

Upstream: no `applicationShouldTerminate` in gpui-pre 0.3.15 (grep of all gpui-pre crates); no upstream issue found or
filed (outward-facing, owner's call). Upstream crate: zed-industries/zed `crates/gpui_macos`.

Remove this folder, the `[patch.crates-io]` entry, the Nib macOS dependency and `on_should_terminate` call once gpui
offers a quit veto (then use it), or when gpui-kit moves off gpui-pre 0.3.15.
