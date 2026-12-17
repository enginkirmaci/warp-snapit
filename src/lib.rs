//! SnapIt — a Windows zone snapper, the standalone Rust implementation of the
//! .NET `Tools.SnapIt` companion's zone snapping. Warp Station reads
//! `layouts/*.json` from the same folder for its SnapIt page preview; the
//! settings files are this app's own.
//!
//! The shared modules (geometry, settings, zone math, rendering) compile on
//! every platform so they can be unit tested on Linux. The Windows engine is
//! gated behind `cfg(windows)`.

pub mod cli;
pub mod config;
pub mod geometry;
pub mod identity;
pub mod log;
pub mod render;
pub mod settings;
pub mod zones;

#[cfg(windows)]
mod app;
#[cfg(windows)]
mod cornering;
#[cfg(windows)]
mod engine;
#[cfg(windows)]
mod hooks;
#[cfg(windows)]
mod overlay;
#[cfg(windows)]
mod parent_watch;
#[cfg(windows)]
mod win32;

#[cfg(windows)]
pub use app::run;
