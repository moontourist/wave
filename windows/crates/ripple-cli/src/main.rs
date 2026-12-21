//! Windows entry point for the shared wave-cli implementation.
#![forbid(unsafe_code)]

fn main() -> std::process::ExitCode { ripple_cli::launch() }
