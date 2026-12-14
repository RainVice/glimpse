#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

//! Unified multi-call entry point for `Glimpse` (`Glimpse.exe` on Windows, `Glimpse` on macOS/Linux).
//!
//! Dispatches immediately by first CLI flag before touching any GPU/UI subsystem so each role
//! retains full OS process isolation while sharing a single deduplicated binary image:
//! - `Glimpse --worker`          -> isolated plugin worker subprocess (zero GPU/GPUI init)
//! - `Glimpse --viewer [args..]` -> Quick Look floating preview overlay
//! - `Glimpse --plugins [args..]`-> standalone Plugin Manager & Settings window
//! - `Glimpse [files..|--quit]`  -> resident tray & global keyboard-hook daemon (zero GPU init)

use std::ffi::OsString;

fn main() -> anyhow::Result<()> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match args.first().and_then(|a| a.to_str()) {
        Some("--worker") => {
            glimpse_worker::run_worker();
            Ok(())
        }
        Some("--viewer") => {
            glimpse_viewer::run_viewer(&args[1..]);
            Ok(())
        }
        Some("--plugins") => {
            glimpse_viewer::run_viewer(&args);
            Ok(())
        }
        _ => glimpse_daemon::run_daemon(&args),
    }
}
