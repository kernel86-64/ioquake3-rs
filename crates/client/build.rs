//! Cross-platform SDL2 native library search-path discovery for `ioquake3`.
//!
//! Zero external dependencies: emits `cargo:rustc-link-search=native=...` hints
//! for `SDL2_LIB_DIR`, `SDL2_DIR` (including Windows SDK `lib/x64`, `lib/x86`,
//! `lib/arm64`, and `lib`), and standard macOS Homebrew/MacPorts prefixes.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn emit_link_search(path: &Path) {
    println!("cargo:rustc-link-search=native={}", path.display());
}

fn try_embed_windows_icon() {
    let manifest_dir = match env::var_os("CARGO_MANIFEST_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => return,
    };
    let icon_path = manifest_dir
        .join("..")
        .join("..")
        .join("misc")
        .join("windows")
        .join("quake3.ico");
    println!("cargo:rerun-if-changed={}", icon_path.display());
    if !icon_path.is_file() {
        return;
    }
    let out_dir = match env::var_os("OUT_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => return,
    };
    let rc_path = out_dir.join("ioquake3_icon.rc");
    let res_path = out_dir.join("ioquake3_icon.res");
    let icon_escaped = icon_path.to_string_lossy().replace('\\', "\\\\");
    let rc_content = format!("1 ICON \"{icon_escaped}\"\r\n");
    if fs::write(&rc_path, rc_content).is_err() {
        return;
    }
    let rc_exe = find_windows_rc_exe();
    let status = Command::new(&rc_exe)
        .args(["/nologo", "/fo"])
        .arg(&res_path)
        .arg(&rc_path)
        .status();
    if status.is_ok_and(|s| s.success()) && res_path.is_file() {
        println!("cargo:rustc-link-arg-bin=ioquake3={}", res_path.display());
    }
}

fn find_windows_rc_exe() -> PathBuf {
    let kits_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(entries) = fs::read_dir(kits_bin) {
        let mut versions: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        versions.sort();
        for ver_dir in versions.into_iter().rev() {
            let candidate = ver_dir.join("x64").join("rc.exe");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    PathBuf::from("rc.exe")
}

fn main() {
    println!("cargo:rerun-if-env-changed=SDL2_LIB_DIR");
    println!("cargo:rerun-if-env-changed=SDL2_DIR");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();

    if target_os == "windows" && target_env == "msvc" {
        try_embed_windows_icon();
    }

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
            "arm" => candidates.push(root.join("lib").join("arm")),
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
