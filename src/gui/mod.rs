//! The Windows desktop app.
//!
//! The window itself is a small Win32 program so the shipped GUI has no
//! runtime beyond Windows. Everything it decides about paths, settings, and
//! layout lives in separate modules that compile and test without a display.

pub mod icon;
pub mod layout;
pub mod settings;
pub mod status;
pub mod validate;

#[cfg(windows)]
mod window;

#[cfg(windows)]
pub use window::{run, self_check, show_error};
