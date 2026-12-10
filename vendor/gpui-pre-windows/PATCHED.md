# gpui-pre-windows 0.3.15 (patched copy)

Copied unchanged from crates.io `gpui-pre-windows` 0.3.15 (Apache-2.0, see LICENSE-APACHE),
used through `[patch.crates-io]` in the workspace `Cargo.toml`.

Only change: `src/events.rs`, `handle_hit_test_msg` returns the caption button
(close / maximize / minimize) before the top resize-band check. Upstream gives the
top frame-thickness band (8 px at 100 % scale) to HTTOP/HTTOPRIGHT even over the
buttons, so clicking the top quarter of the close button did nothing.

Upstream issue: https://github.com/longbridge/gpui-kit/issues/4598

Remove this folder and the `[patch.crates-io]` entry once upstream fixes it, or when
`gpui-kit` moves off gpui-pre-windows 0.3.15 (the patch then stops applying and
cargo warns that it is unused).
