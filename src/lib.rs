//! Core of MacDaddy Default Apps.
//!
//! `catalog` is plain Rust and runs anywhere. Everything that talks to macOS
//! lives in `system` (Launch Services, Spotlight, file attributes) and `ui`.

pub mod catalog;
#[cfg(target_os = "macos")]
pub mod system;
#[cfg(target_os = "macos")]
pub mod ui;
