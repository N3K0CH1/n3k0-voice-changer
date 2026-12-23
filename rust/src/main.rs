//! Entrypoint for N3K0 Voice Changer v4.0 (Native Rust + Slint Studio).
#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]

use std::process::ExitCode;

use n3k0_studio::app::{parse_cli_args, run_app};

fn main() -> ExitCode {
    let cli = parse_cli_args();
    match run_app(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("Error: {err}");
            ExitCode::FAILURE
        }
    }
}
