//! Windows entry point for the shared wave implementation.
#![forbid(unsafe_code)]
#![windows_subsystem = "windows"]

fn main() -> std::process::ExitCode { ripple::launch() }
