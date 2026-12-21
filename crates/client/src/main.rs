//! Rust Quake III Arena client binary backed by real `ioq3-renderer` (`RefExport`).
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

fn main() -> std::process::ExitCode {
    main::run_from_env()
}
