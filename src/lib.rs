//! Core of MacDaddy Default Apps.
//!
//! `catalog` is plain Rust and runs anywhere. Everything that talks to macOS
//! lives in `system` (Launch Services, Spotlight, file attributes), `update`
//! (new versions on GitHub) and `ui`.

pub mod catalog;
#[cfg(target_os = "macos")]
pub mod system;
#[cfg(target_os = "macos")]
pub mod ui;
#[cfg(target_os = "macos")]
pub mod update;
