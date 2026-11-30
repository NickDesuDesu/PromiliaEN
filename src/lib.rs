//! Offline translation patcher for Azur Promilia JP.
//!
//! The library implements the patcher's formats and workflows; the
//! `promiliaen` binary is a thin command-line front end. Every shipped
//! operation runs from this crate alone, without the old application,
//! Node.js, or Python.

pub mod apply;
pub mod backup;
pub mod bundle;
pub mod carry;
pub mod catalog;
pub mod codec;
pub mod concurrency;
pub mod config;
pub mod diag;
pub mod extract;
pub mod game;
pub mod gui;
pub mod ops;
pub mod package;
pub mod pool;
pub mod static_ui;
pub mod tables;
pub mod unity;
pub mod unitycn;
