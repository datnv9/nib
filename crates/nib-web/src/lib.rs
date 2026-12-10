//! nib-web: headless web view (write mode on by default for `nib serve`, arm code except on the owner's Tailscale devices) + CLI (`nib serve|preview|changes|stop|status`).
//! See docs/web-remote.md for the contract and README-feature-matrix.md for what is
//! deliberately not available on the web.
//!
//! The GUI app only needs [`cli_main`]. No GUI dependency; works without a desktop session.

mod api;
pub mod cleanup;
mod cli;
mod conflict;
mod edit;
mod frames;
pub mod gitbin;
mod gitx;
pub use gitx::NULL_FILE;
mod http;
pub mod merge3;
mod sec;
mod server;
pub mod sys;
mod synhl;
mod ui;

pub use cli::{ask, cli_main, parse_args, parse_duration, Opts};
pub use edit::{Edit, OwnerCheck};
pub use server::{start, Config, Running, State};
