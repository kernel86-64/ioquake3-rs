//! Cross-platform SDL2 native library search-path discovery for `ioquake3`.
//!
//! Zero external dependencies: emits `cargo:rustc-link-search=native=...` hints
//! for `SDL2_LIB_DIR`, `SDL2_DIR` (including Windows SDK `lib/x64`, `lib/x86`,
//! `lib/arm64`, and `lib`), and standard macOS Homebrew/MacPorts prefixes.

use std::env;
use std::path::{Path, PathBuf};

fn emit_link_search(path: &Path) {
    println!("cargo:rustc-link-search=native={}", path.display());
}

fn main() {
    println!("cargo:rerun-if-env-changed=SDL2_LIB_DIR");
    println!("cargo:rerun-if-env-changed=SDL2_DIR");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();

    if let Some(lib_dir) = env::var_os("SDL2_LIB_DIR").filter(|v| !v.is_empty()) {
        emit_link_search(Path::new(&lib_dir));
    }

    if let Some(sdl2_dir) = env::var_os("SDL2_DIR").filter(|v| !v.is_empty()) {
        let root = PathBuf::from(sdl2_dir);
        let mut candidates = Vec::new();
        match target_arch.as_str() {
            "x86_64" => candidates.push(root.join("lib").join("x64")),
            "x86" => candidates.push(root.join("lib").join("x86")),
            "aarch64" => candidates.push(root.join("lib").join("arm64")),
            _ => {}
        }
        candidates.push(root.join("lib"));
        candidates.push(root.clone());

        let mut emitted = false;
        for candidate in &candidates {
            if candidate.is_dir() {
                emit_link_search(candidate);
                emitted = true;
            }
        }
        if !emitted {
            emit_link_search(&root.join("lib"));
            emit_link_search(&root);
        }
    }

    if target_os == "macos" {
        for dir in ["/opt/homebrew/lib", "/usr/local/lib", "/opt/local/lib"] {
            let path = Path::new(dir);
            if path.is_dir() {
                emit_link_search(path);
            }
        }
    }
}
