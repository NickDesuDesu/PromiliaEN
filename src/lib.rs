//! Offline translation patcher for Azur Promilia JP.
//!
//! The library implements the patcher's formats and workflows; the
//! `promiliaen` binary is a thin command-line front end. Every shipped
//! operation runs from this crate alone, without the old application,
//! Node.js, or Python.

pub mod codec;
pub mod config;
pub mod package;
pub mod pool;
pub mod tables;
