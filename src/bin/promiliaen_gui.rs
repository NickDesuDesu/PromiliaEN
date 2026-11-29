//! PromiliaEN desktop window.
//!
//! Double-clicking this executable opens the patcher window. The console
//! front end stays in `promiliaen.exe`; this binary is deliberately the GUI
//! subsystem so Explorer does not also open a terminal.
//!
//! `--self-check [--scale <n>]` builds the window without showing it and prints
//! the title, icon, tab order, and control rectangles. The smoke check uses
//! that to verify layout at 100% and 150% scaling.

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

fn main() -> ExitCode {
    #[cfg(windows)]
    {
        let args = std::env::args().skip(1).collect::<Vec<_>>();
        if args.iter().any(|argument| argument == "--self-check") {
            let scale = parse_scale(&args);
            return match promiliaen::gui::self_check(scale) {
                Ok(report) => {
                    print!("{report}");
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("self-check failed: {error}");
                    ExitCode::FAILURE
                }
            };
        }
        match promiliaen::gui::run() {
            Ok(code) => code,
            Err(error) => {
                promiliaen::gui::show_error(&error);
                eprintln!("Error: {error}");
                ExitCode::FAILURE
            }
        }
    }
    #[cfg(not(windows))]
    {
        eprintln!("PromiliaEN-GUI is a Windows application.");
        ExitCode::FAILURE
    }
}

#[cfg(windows)]
fn parse_scale(args: &[String]) -> Option<f64> {
    let mut scale = None;
    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        if let Some(value) = argument.strip_prefix("--scale=") {
            scale = value.trim().parse().ok();
        } else if argument == "--scale" {
            if let Some(value) = args.get(index + 1) {
                scale = value.trim().parse().ok();
                index += 1;
            }
        }
        index += 1;
    }
    scale
}
