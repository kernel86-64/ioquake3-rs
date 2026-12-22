//! Minimal PK3 (ZIP) asset reader for Quake III `.pk3` files.
//!
//! This is a thin-client shortcut; the full `qcommon/files.c` port will later
//! replace it while keeping the same lookup behavior.

use std::collections::{HashMap, HashSet};
use std::fmt::{self, Write as _};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use flate2::read::DeflateDecoder;

use crate::files::{is_ext, path_cmp};
use crate::filters::com_filter_path;
use crate::md4;

/// Local test fixture path used only by developer asset integration tests.
///
/// Production binaries (`ioquake3`, `ioq3ded`) do **not** use this constant; they call
/// [`discover_game_basedir`] to locate `baseq3/` from `--basedir`/`+set fs_basepath`,
/// `Q3_BASEDIR`, the current working directory, the executable's directory, or standard
/// user/system Quake III paths.
pub const DEFAULT_BASEDIR: &str = "/mnt/TOSHIBA2TB/Games/q3a/baseq3";

fn dir_has_file_ci(dir: &Path, target_name: &str) -> bool {
    fs::read_dir(dir).is_ok_and(|entries| {
        entries.filter_map(Result::ok).any(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(target_name))
                && entry.path().is_file()
        })
    })
}

fn dir_has_any_pk3(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|entries| {
        entries.filter_map(Result::ok).any(|entry| {
            entry
                .path()
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("pk3"))
                && entry.path().is_file()
        })
    })
}

fn dir_has_pk3_or_pk3dir(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|entries| {
        entries.filter_map(Result::ok).any(|entry| {
            let path = entry.path();
            let ext = path.extension().and_then(|e| e.to_str());
            (path.is_file() && ext.is_some_and(|e| e.eq_ignore_ascii_case("pk3")))
                || (path.is_dir() && ext.is_some_and(|e| e.eq_ignore_ascii_case("pk3dir")))
        })
    })
}

/// Infer the parent Quake III install root from `basedir`.
///
/// When `basedir` ends in `baseq3` (case-insensitive), returns its parent directory
/// (normalized to `.` for relative `"baseq3"`). Otherwise returns `basedir` itself,
/// matching [`resolve_writable_gamedir_with_home`].
fn infer_root_dir(basedir: &Path) -> PathBuf {
    if basedir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("baseq3"))
    {
        match basedir.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
            _ => PathBuf::from("."),
        }
    } else {
        basedir.to_path_buf()
    }
}

/// Validate and normalize an `fs_game` mod directory name, matching authentic
/// ioquake3 `FS_InvalidGameDir` / `FS_Startup` (`code/qcommon/files.c`).
///
/// - `None`, empty strings, and `"baseq3"` (case-insensitive) normalize to `Ok(None)`.
/// - Rejects `.`, `..`, leading `.`, path separators (`/`, `\`, `:`), and NUL bytes.
///
/// # Errors
///
/// Returns [`AssetError`] if `fs_game` contains invalid path components or separators.
pub fn normalize_fs_game(fs_game: Option<&str>) -> Result<Option<String>, AssetError> {
    let Some(raw) = fs_game else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("baseq3") {
        return Ok(None);
    }
    if trimmed == "."
        || trimmed == ".."
        || trimmed.starts_with('.')
        || trimmed.contains(['/', '\\', ':', '\0'])
    {
        return err(format!("invalid fs_game '{trimmed}'"));
    }
    Ok(Some(trimmed.to_owned()))
}

fn resolve_mod_dir(root_dir: &Path, mod_name: &str) -> Option<PathBuf> {
    let exact = root_dir.join(mod_name);
    if exact.is_dir() {
        return Some(exact);
    }
    let entries = fs::read_dir(root_dir).ok()?;
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.is_dir()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(mod_name))
        {
            return Some(path);
        }
    }
    None
}

fn read_mod_description(mod_dir: &Path, fallback: &str) -> String {
    let Some(desc_path) = resolve_loose_path(mod_dir, "description.txt") else {
        return fallback.to_owned();
    };
    let Ok(bytes) = fs::read(desc_path) else {
        return fallback.to_owned();
    };
    let before_nul = bytes.split(|&b| b == 0).next().unwrap_or(&[]);
    let raw = String::from_utf8_lossy(before_nul);
    let cleaned = raw
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    if cleaned.is_empty() {
        return fallback.to_owned();
    }
    let mut end = cleaned.len().min(255);
    while end > 0 && !cleaned.is_char_boundary(end) {
        end -= 1;
    }
    cleaned[..end].to_owned()
}

/// Resolve a candidate game directory so passing either the Quake III install root
/// (`/path/to/q3a`) or its `baseq3` subfolder (`/path/to/q3a/baseq3`) opens the base
/// game archives and loose `baseq3/` assets cleanly.
#[must_use]
pub fn resolve_game_basedir(basedir: &Path) -> PathBuf {
    if !dir_has_file_ci(basedir, "pak0.pk3") {
        let baseq3 = basedir.join("baseq3");
        if baseq3.is_dir() && dir_has_any_pk3(&baseq3) {
            return baseq3;
        }
    }
    basedir.to_path_buf()
}

fn probe_game_dir(root: &Path) -> Option<PathBuf> {
    let baseq3 = root.join("baseq3");
    if baseq3.is_dir() && dir_has_any_pk3(&baseq3) {
        return Some(baseq3);
    }
    if root.is_dir() && dir_has_file_ci(root, "pak0.pk3") {
        return Some(root.to_path_buf());
    }
    None
}

/// Deterministic, testable implementation of [`default_q3_homepath`] for a target OS.
///
/// Matches authentic ioquake3 `Sys_DefaultHomePath` conventions:
/// - `IOQ3_HOMEPATH` override always wins when present and non-empty.
/// - `"windows"`: `%APPDATA%/Quake3`, falling back to `%USERPROFILE%/AppData/Roaming/Quake3`.
/// - `"macos"`: `$HOME/Library/Application Support/Quake3`.
/// - Linux / other Unix: `$HOME/.q3a`.
#[must_use]
pub fn default_q3_homepath_for_os(
    target_os: &str,
    override_dir: Option<&Path>,
    home: Option<&Path>,
    appdata: Option<&Path>,
    userprofile: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(dir) = override_dir.filter(|p| !p.as_os_str().is_empty()) {
        return Some(dir.to_path_buf());
    }
    match target_os {
        "windows" => {
            if let Some(app) = appdata.filter(|p| !p.as_os_str().is_empty()) {
                return Some(app.join("Quake3"));
            }
            userprofile
                .filter(|p| !p.as_os_str().is_empty())
                .map(|profile| profile.join("AppData").join("Roaming").join("Quake3"))
        }
        "macos" => home
            .filter(|p| !p.as_os_str().is_empty())
            .map(|h| h.join("Library").join("Application Support").join("Quake3")),
        "android" => home
            .filter(|p| !p.as_os_str().is_empty())
            .map(|h| h.join("ioquake3-rs")),
        "ios" => home
            .filter(|p| !p.as_os_str().is_empty())
            .map(|h| h.join("Documents")),
        _ => home
            .filter(|p| !p.as_os_str().is_empty())
            .map(|h| h.join(".q3a")),
    }
}

/// Return the authentic Quake III Arena / ioquake3 per-user home directory (`fs_homepath`),
/// overridable via `IOQ3_HOMEPATH` for testing/custom setups:
///
/// - Windows: `%APPDATA%\Quake3` (falling back to `%USERPROFILE%\AppData\Roaming\Quake3`)
/// - macOS: `$HOME/Library/Application Support/Quake3`
/// - Linux / other Unix: `$HOME/.q3a`
#[must_use]
pub fn default_q3_homepath() -> Option<PathBuf> {
    let override_dir = std::env::var_os("IOQ3_HOMEPATH").map(PathBuf::from);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let appdata = std::env::var_os("APPDATA").map(PathBuf::from);
    let userprofile = std::env::var_os("USERPROFILE").map(PathBuf::from);
    default_q3_homepath_for_os(
        std::env::consts::OS,
        override_dir.as_deref(),
        home.as_deref(),
        appdata.as_deref(),
        userprofile.as_deref(),
    )
}

fn dir_is_writable(dir: &Path) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".ioq3_write_probe_{}", std::process::id()));
    if fs::File::create(&probe).is_err() {
        return false;
    }
    let _ = fs::remove_file(&probe);
    true
}

/// Resolve the writable game directory for `q3config.cfg`, `screenshots/`, `condump`, and
/// downloaded `.pk3` archives, matching authentic Quake III Arena / ioquake3 layout:
///
/// 1. `<basedir>` (i.e. `<game_root>/baseq3`, or `<game_root>/<gamedir>` for mods) when writable
/// 2. `~/.q3a/<gamedir>` (`fs_homepath`) when `<basedir>` is read-only or unavailable
/// 3. `./<gamedir>` as a last-resort fallback if `$HOME` is unset
#[must_use]
pub fn resolve_writable_gamedir(basedir: Option<&Path>, gamedir: &str) -> PathBuf {
    resolve_writable_gamedir_with_home(basedir, default_q3_homepath().as_deref(), gamedir)
}

/// Deterministic, testable implementation of [`resolve_writable_gamedir`].
#[must_use]
pub fn resolve_writable_gamedir_with_home(
    basedir: Option<&Path>,
    homepath: Option<&Path>,
    gamedir: &str,
) -> PathBuf {
    if let Some(bd) = basedir {
        let candidate = if bd
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(gamedir))
        {
            bd.to_path_buf()
        } else if bd
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("baseq3"))
        {
            bd.parent()
                .map_or_else(|| bd.join(gamedir), |parent| parent.join(gamedir))
        } else {
            bd.join(gamedir)
        };
        if dir_is_writable(&candidate) {
            return candidate;
        }
    }

    if let Some(home) = homepath {
        let candidate = home.join(gamedir);
        if dir_is_writable(&candidate) {
            return candidate;
        }
    }

    PathBuf::from(gamedir)
}

/// Discover the Quake III Arena `baseq3` asset directory without any hardcoded machine paths,
/// matching authentic ioquake3 (`FS_Startup` / `Sys_DefaultInstallPath` / `Sys_DefaultHomePath`):
///
/// 1. Explicit CLI override (`--basedir` or `+set fs_basepath`)
/// 2. `Q3_BASEDIR` / `IOQ3_BASEDIR` environment variable
/// 3. Current working directory (`./baseq3/` or `./pak0.pk3`)
/// 4. Directory containing the running executable (`<exe_dir>/baseq3/` or `<exe_dir>/pak0.pk3`)
/// 5. Standard user home paths (`~/.q3a` / `$XDG_DATA_HOME/ioquake3` on Linux,
///    `~/Library/Application Support/Quake3` on macOS, `%APPDATA%\Quake3` on Windows)
/// 6. Standard system install paths (`/usr/share/games/quake3` on Linux,
///    `/Applications/Quake3` on macOS, `C:\Program Files (x86)\Quake III Arena` and
///    `C:\Program Files\Quake III Arena` on Windows)
///
/// # Errors
///
/// Returns an [`AssetError`] if an explicit directory does not exist or if no candidate
/// directory contains `.pk3` game assets.
pub fn discover_game_basedir(explicit: Option<&Path>) -> Result<PathBuf, AssetError> {
    let env_dir = std::env::var_os("Q3_BASEDIR")
        .or_else(|| std::env::var_os("IOQ3_BASEDIR"))
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let cwd = std::env::current_dir().ok();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let standard_roots = platform_standard_game_roots(exe_dir.as_deref());

    discover_game_basedir_with(
        explicit,
        env_dir.as_deref(),
        cwd.as_deref(),
        exe_dir.as_deref(),
        &standard_roots,
    )
}

fn platform_standard_game_roots(exe_dir: Option<&Path>) -> Vec<PathBuf> {
    let _ = exe_dir;
    let mut standard_roots = Vec::new();
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
        {
            standard_roots.push(appdata.join("Quake3"));
        } else if let Some(profile) = std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
        {
            standard_roots.push(profile.join("AppData").join("Roaming").join("Quake3"));
        }
        standard_roots.push(PathBuf::from(r"C:\Program Files (x86)\Quake III Arena"));
        standard_roots.push(PathBuf::from(r"C:\Program Files\Quake III Arena"));
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(macos_dir) = exe_dir
            && macos_dir
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == "MacOS")
            && let Some(contents_dir) = macos_dir.parent()
            && contents_dir
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == "Contents")
            && let Some(app_dir) = contents_dir.parent()
            && let Some(bundle_parent) = app_dir.parent()
        {
            standard_roots.push(bundle_parent.to_path_buf());
        }
        if let Some(home) = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
        {
            standard_roots.push(
                home.join("Library")
                    .join("Application Support")
                    .join("Quake3"),
            );
            standard_roots.push(home.join(".q3a"));
        }
        standard_roots.push(PathBuf::from("/Applications/ioquake3"));
        standard_roots.push(PathBuf::from("/Applications/Quake3"));
    }
    #[cfg(target_os = "android")]
    {
        standard_roots.push(PathBuf::from(
            "/sdcard/Android/data/org.ioquake.ioquake3rs/files",
        ));
        standard_roots.push(PathBuf::from(
            "/storage/emulated/0/Android/data/org.ioquake.ioquake3rs/files",
        ));
        standard_roots.push(PathBuf::from("/sdcard/ioquake3-rs"));
        standard_roots.push(PathBuf::from("/storage/emulated/0/ioquake3-rs"));
        standard_roots.push(PathBuf::from("/sdcard/Quake3"));
    }
    #[cfg(target_os = "ios")]
    {
        if let Some(home) = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
        {
            standard_roots.push(home.join("Documents"));
            standard_roots.push(
                home.join("Library")
                    .join("Application Support")
                    .join("ioquake3-rs"),
            );
        }
    }
    #[cfg(all(
        unix,
        not(target_os = "macos"),
        not(target_os = "android"),
        not(target_os = "ios")
    ))]
    {
        if let Some(home) = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
        {
            standard_roots.push(home.join(".q3a"));
            if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
            {
                standard_roots.push(xdg.join("ioquake3"));
            } else {
                standard_roots.push(home.join(".local").join("share").join("ioquake3"));
            }
        }
        standard_roots.push(PathBuf::from("/usr/share/games/quake3"));
        standard_roots.push(PathBuf::from("/usr/local/share/games/quake3"));
    }

    standard_roots
}

/// Deterministic, testable implementation of [`discover_game_basedir`].
///
/// # Errors
///
/// Returns an [`AssetError`] if no Quake III Arena asset directory could be found.
pub fn discover_game_basedir_with(
    explicit: Option<&Path>,
    env_dir: Option<&Path>,
    cwd: Option<&Path>,
    exe_dir: Option<&Path>,
    standard_roots: &[PathBuf],
) -> Result<PathBuf, AssetError> {
    if let Some(dir) = explicit {
        let resolved = resolve_game_basedir(dir);
        if resolved.is_dir() {
            return Ok(resolved);
        }
        return err(format!(
            "specified basedir {} does not exist (expected a folder containing pak0.pk3 or baseq3/pak0.pk3)",
            dir.display()
        ));
    }

    if let Some(dir) = env_dir {
        let resolved = resolve_game_basedir(dir);
        if resolved.is_dir() && dir_has_any_pk3(&resolved) {
            return Ok(resolved);
        }
    }

    if let Some(dir) = cwd
        && let Some(found) = probe_game_dir(dir)
    {
        return Ok(found);
    }

    if let Some(dir) = exe_dir
        && let Some(found) = probe_game_dir(dir)
    {
        return Ok(found);
    }

    for root in standard_roots {
        if let Some(found) = probe_game_dir(root) {
            return Ok(found);
        }
    }

    err(
        "could not locate Quake III Arena game files (baseq3/pak0.pk3); \
         run ioquake3-rs from your Quake III Arena folder, place the binary next to baseq3/, \
         set Q3_BASEDIR, or pass --basedir <path> / +set fs_basepath <path>",
    )
}

/// Asset loading error.
#[derive(Debug)]
pub struct AssetError(String);

impl AssetError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for AssetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for AssetError {}

fn err<T>(message: impl Into<String>) -> Result<T, AssetError> {
    Err(AssetError(message.into()))
}

fn u16_at(data: &[u8], off: usize) -> Option<u16> {
    let bytes: [u8; 2] = data.get(off..off.checked_add(2)?)?.try_into().ok()?;
    Some(u16::from_le_bytes(bytes))
}
fn u32_at(data: &[u8], off: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(off..off.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}
fn usize_at(data: &[u8], off: usize) -> Option<usize> {
    u32_at(data, off).and_then(|v| usize::try_from(v).ok())
}

/// Blend factor from a `blendFunc` shader directive.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum BlendFactor {
    #[default]
    One,
    Zero,
    SrcAlpha,
    OneMinusSrcAlpha,
    DstColor,
    OneMinusDstColor,
    SrcColor,
    OneMinusSrcColor,
    SrcAlphaSaturate,
    DstAlpha,
    OneMinusDstAlpha,
}

impl BlendFactor {
    /// Parse a Quake III blend factor name (case-insensitive, optional `GL_` prefix).
    pub fn parse(token: &str) -> Option<Self> {
        let token = token.trim_matches('"').to_ascii_lowercase();
        let normalized = token.strip_prefix("gl_").unwrap_or(token.as_str());
        let factor = match normalized {
            "one" => Self::One,
            "zero" => Self::Zero,
            "src_alpha" | "srcalpha" => Self::SrcAlpha,
            "one_minus_src_alpha" | "oneminussrcalpha" | "om_src_alpha" => Self::OneMinusSrcAlpha,
            "dst_color" | "dstcolor" => Self::DstColor,
            "one_minus_dst_color" | "oneminusdstcolor" => Self::OneMinusDstColor,
            "src_color" | "srccolor" => Self::SrcColor,
            "one_minus_src_color" | "oneminussrccolor" => Self::OneMinusSrcColor,
            "src_alpha_saturate" | "srcalphasaturate" => Self::SrcAlphaSaturate,
            "dst_alpha" | "dstalpha" => Self::DstAlpha,
            "one_minus_dst_alpha" | "oneminusdstalpha" => Self::OneMinusDstAlpha,
            _ => return None,
        };
        Some(factor)
    }
}

/// RGB generation mode for a shader stage.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RgbGen {
    #[default]
    Identity,
    IdentityLighting,
    Entity,
    OneMinusEntity,
    Vertex,
    OneMinusVertex,
    Wave,
    ExactVertex,
    ExactEntity,
    Custom,
}

/// Alpha generation mode for a shader stage.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum AlphaGen {
    #[default]
    Identity,
    Wave,
    OneMinusEntity,
    Entity,
    Vertex,
    OneMinusVertex,
    Custom,
}

/// Texture coordinate generation mode for a shader stage.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TcGen {
    #[default]
    Texture,
    Lightmap,
    Identity,
    Environment,
    Vector,
}

/// Texture coordinate animation/modifier for a shader stage.
#[derive(Clone, Debug, PartialEq)]
pub enum TcMod {
    Scroll {
        scroll: [f32; 2],
    },
    Scale {
        scale: [f32; 2],
    },
    Rotate {
        speed: f32,
    },
    Stretch {
        amplitude: f32,
        waveform: f32,
    },
    Turb {
        amplitude: f32,
        frequency: f32,
        phase: f32,
    },
}

fn parse_f32_token(tokens: &[&str], index: usize) -> Option<f32> {
    tokens.get(index)?.trim_matches('"').parse::<f32>().ok()
}

impl TcMod {
    /// Parse a `tcMod` directive from tokens, with or without a leading `tcMod`.
    pub fn parse(tokens: &[&str]) -> Option<Self> {
        let tokens = if tokens
            .first()
            .is_some_and(|token| token.eq_ignore_ascii_case("tcmod"))
        {
            tokens.get(1..)?
        } else {
            tokens
        };
        let kind = *tokens.first()?;
        let args = tokens.get(1..).unwrap_or_default();
        let modifier = match kind.to_ascii_lowercase().as_str() {
            "scroll" => Self::Scroll {
                scroll: [
                    parse_f32_token(args, 0).unwrap_or(0.0),
                    parse_f32_token(args, 1).unwrap_or(0.0),
                ],
            },
            "scale" => Self::Scale {
                scale: [
                    parse_f32_token(args, 0).unwrap_or(1.0),
                    parse_f32_token(args, 1).unwrap_or(1.0),
                ],
            },
            "rotate" => Self::Rotate {
                speed: parse_f32_token(args, 0).unwrap_or(0.0),
            },
            "stretch" => {
                let numbers: Vec<f32> = args
                    .iter()
                    .filter_map(|token| token.trim_matches('"').parse::<f32>().ok())
                    .collect();
                let amplitude = numbers.first().copied().unwrap_or(0.0);
                let waveform = numbers.get(1).copied().unwrap_or(0.0);
                Self::Stretch {
                    amplitude,
                    waveform,
                }
            }
            "turb" => Self::Turb {
                amplitude: parse_f32_token(args, 0).unwrap_or(0.0),
                frequency: parse_f32_token(args, 1).unwrap_or(0.0),
                phase: parse_f32_token(args, 2).unwrap_or(0.0),
            },
            _ => return None,
        };
        Some(modifier)
    }
}

/// One render stage of a shader, parsed from a nested `{ ... }` block.
#[derive(Clone, Debug, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "mirrors independent shader stage map and depth flags"
)]
pub struct ShaderStage {
    pub map_image: Option<String>,
    pub anim_frames: Vec<String>,
    pub anim_freq: f32,
    pub blend_src: BlendFactor,
    pub blend_dst: BlendFactor,
    pub blend_func_set: bool,
    pub rgb_gen: RgbGen,
    pub alpha_gen: AlphaGen,
    pub tc_gen: TcGen,
    pub tc_mods: Vec<TcMod>,
    pub depth_write: bool,
    pub is_lightmap: bool,
    pub is_white: bool,
    pub is_none: bool,
}

impl Default for ShaderStage {
    fn default() -> Self {
        Self {
            map_image: None,
            anim_frames: Vec::new(),
            anim_freq: 0.0,
            blend_src: BlendFactor::One,
            blend_dst: BlendFactor::Zero,
            blend_func_set: false,
            rgb_gen: RgbGen::Identity,
            alpha_gen: AlphaGen::Identity,
            tc_gen: TcGen::Texture,
            tc_mods: Vec::new(),
            depth_write: false,
            is_lightmap: false,
            is_white: false,
            is_none: false,
        }
    }
}

/// Sky box parameters from a `skyparms` directive.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SkyParms {
    pub outerbox: Option<String>,
    pub cloud_height: f32,
    pub innerbox: Option<String>,
}

/// Minimal shader-script info needed by the thin renderer.
#[derive(Clone, Debug, Default, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "mirrors independent shader script surface flags and blend mode"
)]
pub struct ShaderInfo {
    // Single-stage fallback fields kept for existing renderer/client paths.
    pub editor_image: Option<String>,
    pub map_image: Option<String>,
    pub map_image2: Option<String>,
    pub nodraw: bool,
    pub sky: bool,
    pub transparent: bool,
    pub blend_add: bool,
    // Full multi-stage shader metadata.
    pub stages: Vec<ShaderStage>,
    pub skyparms: Option<SkyParms>,
    pub cull_none: bool,
    pub fog: bool,
    pub surfaceparms: Vec<String>,
}

#[derive(Clone, Debug)]
struct ZipEntry {
    method: u16,
    compressed: usize,
    uncompressed: usize,
    local_header: usize,
}

/// Normalize a qpath for case- and separator-insensitive lookups, matching
/// `FS_FilenameCompare` (`\` and `:` compare as `/`, ASCII is folded).
fn normalize_name(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '\\' | ':' => '/',
            _ => c.to_ascii_lowercase(),
        })
        .collect()
}

#[derive(Clone, Debug)]
struct PakArchive {
    name: String,
    file: Arc<Mutex<fs::File>>,
    file_len: u64,
    entries: Arc<HashMap<String, ZipEntry>>,
    entries_lower: Arc<HashMap<String, String>>,
    header_crcs: Arc<[u32]>,
}

impl PakArchive {
    fn open(path: &Path) -> Result<Self, AssetError> {
        let mut file = fs::File::open(path)
            .map_err(|e| AssetError(format!("open {}: {e}", path.display())))?;
        let file_len = file
            .metadata()
            .map_err(|e| AssetError(format!("stat {}: {e}", path.display())))?
            .len();
        let name = match path.file_name() {
            Some(n) => n.to_string_lossy().into_owned(),
            None => path.display().to_string(),
        };
        if file_len < 22 {
            return err(format!("{name}: file too small for ZIP"));
        }
        let tail_start = file_len.saturating_sub(65_557);
        let tail_len = usize::try_from(file_len - tail_start)
            .map_err(|e| AssetError(format!("{name}: tail length overflow: {e}")))?;
        file.seek(SeekFrom::Start(tail_start))
            .map_err(|e| AssetError(format!("{name}: seek tail: {e}")))?;
        let mut tail = vec![0_u8; tail_len];
        file.read_exact(&mut tail)
            .map_err(|e| AssetError(format!("{name}: read tail: {e}")))?;

        let mut eocd = None;
        for pos in (0..=tail.len() - 22).rev() {
            if tail.get(pos..pos + 4) == Some(&[0x50, 0x4b, 0x05, 0x06]) {
                eocd = Some(pos);
                break;
            }
        }
        let eocd = eocd.ok_or_else(|| AssetError(format!("{name}: no ZIP EOCD")))?;
        let count = usize::from(u16_at(&tail, eocd + 10).unwrap_or(0));
        let cd_size = usize_at(&tail, eocd + 12)
            .ok_or_else(|| AssetError(format!("{name}: bad central directory size")))?;
        let cd_offset = u32_at(&tail, eocd + 16)
            .ok_or_else(|| AssetError(format!("{name}: bad central directory offset")))?;
        let cd_offset_u64 = u64::from(cd_offset);
        let cd_end_u64 = cd_offset_u64
            .checked_add(u64::try_from(cd_size).unwrap_or(u64::MAX))
            .ok_or_else(|| AssetError(format!("{name}: central directory range overflow")))?;
        if cd_end_u64 > file_len {
            return err(format!("{name}: central directory exceeds file length"));
        }
        file.seek(SeekFrom::Start(cd_offset_u64))
            .map_err(|e| AssetError(format!("{name}: seek central directory: {e}")))?;
        let mut cd_buf = vec![0_u8; cd_size];
        file.read_exact(&mut cd_buf)
            .map_err(|e| AssetError(format!("{name}: read central directory: {e}")))?;

        let mut entries = HashMap::with_capacity(count);
        let mut entries_lower = HashMap::with_capacity(count);
        let mut header_crcs = Vec::with_capacity(count);
        let mut off = 0_usize;
        for _ in 0..count {
            if u32_at(&cd_buf, off) != Some(0x0201_4b50) {
                return err(format!("{name}: bad central directory signature"));
            }
            let method = u16_at(&cd_buf, off + 10).unwrap_or(0);
            let crc32 = u32_at(&cd_buf, off + 16).unwrap_or(0);
            let compressed = usize_at(&cd_buf, off + 20).unwrap_or(0);
            let uncompressed = usize_at(&cd_buf, off + 24).unwrap_or(0);
            if uncompressed > 0 {
                header_crcs.push(crc32);
            }
            let name_len = usize::from(u16_at(&cd_buf, off + 28).unwrap_or(0));
            let extra_len = usize::from(u16_at(&cd_buf, off + 30).unwrap_or(0));
            let comment_len = usize::from(u16_at(&cd_buf, off + 32).unwrap_or(0));
            let local_header = usize_at(&cd_buf, off + 42).unwrap_or(0);
            let name_start = off + 46;
            let name_end = name_start
                .checked_add(name_len)
                .ok_or_else(|| AssetError(format!("{name}: name overflow")))?;
            let raw_name = cd_buf
                .get(name_start..name_end)
                .ok_or_else(|| AssetError(format!("{name}: truncated central directory")))?;
            let entry_name = String::from_utf8_lossy(raw_name).into_owned();
            entries_lower.insert(normalize_name(&entry_name), entry_name.clone());
            entries.insert(
                entry_name,
                ZipEntry {
                    method,
                    compressed,
                    uncompressed,
                    local_header,
                },
            );
            off = name_end
                .checked_add(extra_len)
                .and_then(|v| v.checked_add(comment_len))
                .ok_or_else(|| AssetError(format!("{name}: central directory overflow")))?;
        }
        Ok(Self {
            name,
            file: Arc::new(Mutex::new(file)),
            file_len,
            entries: Arc::new(entries),
            entries_lower: Arc::new(entries_lower),
            header_crcs: Arc::from(header_crcs),
        })
    }

    fn checksum(&self) -> i32 {
        let mut bytes = Vec::with_capacity(self.header_crcs.len().saturating_mul(4));
        for &crc in self.header_crcs.iter() {
            bytes.extend_from_slice(&crc.to_le_bytes());
        }
        md4::block_checksum(&bytes).cast_signed()
    }

    fn pure_checksum(&self, checksum_feed: i32) -> i32 {
        let mut bytes = Vec::with_capacity((self.header_crcs.len() + 1).saturating_mul(4));
        bytes.extend_from_slice(&checksum_feed.to_le_bytes());
        for &crc in self.header_crcs.iter() {
            bytes.extend_from_slice(&crc.to_le_bytes());
        }
        md4::block_checksum(&bytes).cast_signed()
    }

    fn contains(&self, entry_name: &str) -> bool {
        self.entries_lower.contains_key(&normalize_name(entry_name))
    }

    fn read(&self, entry_name: &str) -> Result<Option<Vec<u8>>, AssetError> {
        let Some(actual) = self.entries_lower.get(&normalize_name(entry_name)) else {
            return Ok(None);
        };
        let entry_name = actual.as_str();
        let Some(entry) = self.entries.get(entry_name) else {
            return Ok(None);
        };
        let local = u64::try_from(entry.local_header)
            .map_err(|e| AssetError(format!("{}: local header offset overflow: {e}", self.name)))?;
        let raw = {
            let mut file = self
                .file
                .lock()
                .map_err(|e| AssetError(format!("{}: archive lock poisoned: {e}", self.name)))?;
            if local.saturating_add(30) > self.file_len {
                return err(format!(
                    "{}: truncated local header for {entry_name}",
                    self.name
                ));
            }
            file.seek(SeekFrom::Start(local))
                .map_err(|e| AssetError(format!("{}: seek {entry_name}: {e}", self.name)))?;
            let mut hdr = [0_u8; 30];
            file.read_exact(&mut hdr)
                .map_err(|e| AssetError(format!("{}: read header {entry_name}: {e}", self.name)))?;
            if u32_at(&hdr, 0) != Some(0x0403_4b50) {
                return err(format!("{}: bad local header for {entry_name}", self.name));
            }
            let name_len = u64::from(u16_at(&hdr, 26).unwrap_or(0));
            let extra_len = u64::from(u16_at(&hdr, 28).unwrap_or(0));
            let start = local
                .checked_add(30)
                .and_then(|v| v.checked_add(name_len))
                .and_then(|v| v.checked_add(extra_len))
                .ok_or_else(|| AssetError(format!("{}: local header overflow", self.name)))?;
            let comp_u64 = u64::try_from(entry.compressed)
                .map_err(|e| AssetError(format!("{}: compressed size overflow: {e}", self.name)))?;
            let end = start
                .checked_add(comp_u64)
                .ok_or_else(|| AssetError(format!("{}: compressed size overflow", self.name)))?;
            if end > self.file_len {
                return err(format!("{}: truncated entry {entry_name}", self.name));
            }
            file.seek(SeekFrom::Start(start)).map_err(|e| {
                AssetError(format!("{}: seek payload {entry_name}: {e}", self.name))
            })?;
            let mut buf = vec![0_u8; entry.compressed];
            file.read_exact(&mut buf).map_err(|e| {
                AssetError(format!("{}: read payload {entry_name}: {e}", self.name))
            })?;
            buf
        };
        match entry.method {
            0 => Ok(Some(raw)),
            8 => {
                let mut decoder = DeflateDecoder::new(raw.as_slice());
                let mut out = Vec::with_capacity(entry.uncompressed);
                decoder
                    .read_to_end(&mut out)
                    .map_err(|e| AssetError(format!("{}: inflate {entry_name}: {e}", self.name)))?;
                Ok(Some(out))
            }
            method => err(format!(
                "{}: unsupported ZIP method {method} for {entry_name}",
                self.name
            )),
        }
    }
}

fn open_directory_archives(basedir: &Path) -> Result<Vec<PakArchive>, AssetError> {
    let entries = fs::read_dir(basedir)
        .map_err(|e| AssetError(format!("open basedir {}: {e}", basedir.display())))?;
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("pk3"))
        })
        .collect();
    paths.sort();
    let mut archives = Vec::new();
    for path in paths {
        archives.push(PakArchive::open(&path)?);
    }
    Ok(archives)
}

/// List matching files from `archives` (later archives have higher priority).
///
/// Mirrors the non-recursive `FS_GetFileList` directory filter: `dir` is a
/// directory prefix (empty for root), entries ending in `/` are directories and
/// skipped, and only entries directly inside `dir` are returned. Returned names
/// are relative to `dir` (basenames) and sorted with [`path_cmp`].
fn file_list_from_archives(archives: &[PakArchive], dir: &str, ext: &str) -> Vec<String> {
    let dir_norm = normalize_name(dir);
    let dir_norm = dir_norm.trim_matches('/');
    let prefix = if dir_norm.is_empty() {
        String::new()
    } else {
        format!("{dir_norm}/")
    };
    let ext_bytes = ext.as_bytes();
    let mut seen: HashSet<String> = HashSet::new();
    let mut names: Vec<String> = Vec::new();
    for archive in archives.iter().rev() {
        for entry_name in archive.entries_lower.values() {
            let entry_norm = normalize_name(entry_name);
            if entry_norm.ends_with('/') {
                continue;
            }
            if !prefix.is_empty() && !entry_norm.starts_with(&prefix) {
                continue;
            }
            let Some(rel) = entry_name.get(prefix.len()..) else {
                continue;
            };
            if rel.is_empty() || rel.contains(['/', '\\', ':']) {
                continue;
            }
            if !is_ext(rel.as_bytes(), ext_bytes, rel.len()) {
                continue;
            }
            let key = rel.to_ascii_lowercase();
            if seen.insert(key) {
                names.push(rel.to_string());
            }
        }
    }
    names.sort_by(|a, b| {
        let order = path_cmp(a.as_bytes(), b.as_bytes());
        if order == 0 { a.cmp(b) } else { order.cmp(&0) }
    });
    names
}

/// Resolve a relative Quake asset path under `basedir`, matching path separators
/// (`\`, `:`, `/`) and falling back to case-insensitive segment lookup on
/// case-sensitive filesystems. Rejects path traversal (`..`), empty segments, and
/// absolute paths.
fn resolve_loose_path(basedir: &Path, entry_name: &str) -> Option<PathBuf> {
    let trimmed = entry_name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized: String = trimmed
        .chars()
        .map(|c| match c {
            '\\' | ':' => '/',
            _ => c,
        })
        .collect();
    let rel = normalized.trim_start_matches('/');
    if rel.is_empty() {
        return None;
    }
    let mut segments = Vec::new();
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return None;
        }
        segments.push(seg);
    }

    // Fast path: exact case match.
    let mut exact = basedir.to_path_buf();
    for seg in &segments {
        exact.push(seg);
    }
    if exact.is_file() {
        return Some(exact);
    }

    // Case-insensitive segment walk for Linux/Unix filesystems when a user drops
    // e.g. `music/SONIC5.WAV` vs `music/sonic5.wav`.
    let mut current = basedir.to_path_buf();
    for seg in &segments {
        let direct = current.join(seg);
        if direct.exists() {
            current = direct;
            continue;
        }
        let entries = fs::read_dir(&current).ok()?;
        let mut matched = None;
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name();
            if name.to_str().is_some_and(|s| s.eq_ignore_ascii_case(seg)) {
                matched = Some(entry.path());
                break;
            }
        }
        current = matched?;
    }
    current.is_file().then_some(current)
}

fn resolve_loose_dir(basedir: &Path, dir: &str) -> Option<PathBuf> {
    let normalized = normalize_name(dir);
    let rel = normalized.trim_matches('/');
    if rel.is_empty() {
        return basedir.is_dir().then(|| basedir.to_path_buf());
    }
    let mut segments = Vec::new();
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return None;
        }
        segments.push(seg);
    }
    let mut current = basedir.to_path_buf();
    for seg in segments {
        let direct = current.join(seg);
        if direct.is_dir() {
            current = direct;
            continue;
        }
        let entries = fs::read_dir(&current).ok()?;
        let mut matched = None;
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if path.is_dir()
                && entry
                    .file_name()
                    .to_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case(seg))
            {
                matched = Some(path);
                break;
            }
        }
        current = matched?;
    }
    current.is_dir().then_some(current)
}

fn loose_file_list(basedir: &Path, dir: &str, ext: &str) -> Vec<String> {
    let Some(target_dir) = resolve_loose_dir(basedir, dir) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(target_dir) else {
        return Vec::new();
    };
    let ext_bytes = ext.as_bytes();
    let mut names = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        if !entry.file_type().is_ok_and(|ft| ft.is_file()) {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !is_ext(name.as_bytes(), ext_bytes, name.len()) {
            continue;
        }
        names.push(name);
    }
    names
}

fn collect_loose_filtered_files(
    root: &Path,
    rel_prefix: &str,
    filter_bytes: &[u8],
    seen: &mut HashSet<String>,
    out: &mut Vec<String>,
) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let rel = if rel_prefix.is_empty() {
            name
        } else {
            format!("{rel_prefix}/{name}")
        };
        if file_type.is_dir() {
            collect_loose_filtered_files(&entry.path(), &rel, filter_bytes, seen, out);
        } else if file_type.is_file() {
            let entry_norm = normalize_name(&rel);
            if com_filter_path(filter_bytes, entry_norm.as_bytes(), false)
                && seen.insert(entry_norm)
            {
                out.push(rel);
            }
        }
    }
}

fn append_extra_pk3s(set: &mut PakSet, dir: &Path) {
    if !dir.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("pk3"))
        })
        .collect();
    paths.sort();
    for path in paths {
        let _ = set.add_pk3_file(&path);
    }
}

/// Collection of `.pk3` archives in a base directory (plus optional `fs_game` mod overlay
/// and downloaded archives).
#[derive(Clone, Debug)]
pub struct PakSet {
    basedir: Option<PathBuf>,
    root_dir: Option<PathBuf>,
    mod_dir: Option<PathBuf>,
    fs_game: String,
    base_archive_count: usize,
    archives: Vec<PakArchive>,
}

impl PakSet {
    /// Open all `*.pk3` files in `basedir` in filename order.
    ///
    /// # Errors
    ///
    /// Returns an error on I/O or ZIP parsing errors.
    pub fn open(basedir: &Path) -> Result<Self, AssetError> {
        let archives = open_directory_archives(basedir)?;
        if archives.is_empty() {
            return err(format!("no .pk3 files found in {}", basedir.display()));
        }
        let base_archive_count = archives.len();
        Ok(Self {
            basedir: Some(basedir.to_path_buf()),
            root_dir: Some(infer_root_dir(basedir)),
            mod_dir: None,
            fs_game: String::new(),
            base_archive_count,
            archives,
        })
    }

    /// Open `baseq3_dir` and mount an optional `fs_game` mod directory (`<root>/<fs_game>`)
    /// at higher search priority over `baseq3` (both its `.pk3` archives and loose files).
    ///
    /// Passing `None`, `Some("")`, or `Some("baseq3")` mounts `baseq3` alone.
    ///
    /// # Errors
    ///
    /// Returns an error if `baseq3_dir` cannot be opened, if `fs_game` is invalid
    /// (path traversal or separators), if the requested mod directory does not exist,
    /// or if reading a mod `.pk3` archive fails.
    pub fn open_with_fs_game(baseq3_dir: &Path, fs_game: Option<&str>) -> Result<Self, AssetError> {
        Self::open_with_extra_dirs_and_fs_game(baseq3_dir, &[], fs_game)
    }

    /// Open all `*.pk3` files in `basedir` plus any previously downloaded `*.pk3`
    /// archives found in `extra_dirs` (scanning each existing extra directory and
    /// its `baseq3/` subdirectory while ignoring missing directories or corrupt
    /// partial files).
    ///
    /// # Errors
    ///
    /// Returns an error if `basedir` itself cannot be opened or contains no valid `.pk3` archives.
    pub fn open_with_extra_dirs(basedir: &Path, extra_dirs: &[&Path]) -> Result<Self, AssetError> {
        Self::open_with_extra_dirs_and_fs_game(basedir, extra_dirs, None)
    }

    /// Open `baseq3_dir`, mount any downloaded `.pk3` archives from `extra_dirs`, and
    /// overlay an optional `fs_game` mod directory (`<root>/<fs_game>` plus any
    /// `<extra_dir>/<fs_game>` archives) at higher priority over `baseq3`.
    ///
    /// # Errors
    ///
    /// Returns an error if `baseq3_dir` cannot be opened, if `fs_game` is invalid,
    /// if the requested mod directory does not exist, or if opening a mod `.pk3` fails.
    pub fn open_with_extra_dirs_and_fs_game(
        baseq3_dir: &Path,
        extra_dirs: &[&Path],
        fs_game: Option<&str>,
    ) -> Result<Self, AssetError> {
        let normalized_mod = normalize_fs_game(fs_game)?;
        let resolved_base = resolve_game_basedir(baseq3_dir);
        let mut set = Self::open(&resolved_base)?;
        for extra_dir in extra_dirs {
            append_extra_pk3s(&mut set, extra_dir);
            append_extra_pk3s(&mut set, &extra_dir.join("baseq3"));
        }
        set.base_archive_count = set.archives.len();

        let Some(mod_name) = normalized_mod else {
            return Ok(set);
        };
        let Some(root_dir) = set.root_dir.clone() else {
            return err(format!(
                "cannot resolve install root for mod '{mod_name}' from {}",
                resolved_base.display()
            ));
        };
        let mod_path = resolve_mod_dir(&root_dir, &mod_name).or_else(|| {
            extra_dirs
                .iter()
                .find_map(|extra| resolve_mod_dir(extra, &mod_name))
        });
        let Some(mod_path) = mod_path else {
            return err(format!(
                "mod directory '{mod_name}' not found under {}",
                root_dir.display()
            ));
        };

        let mut mod_archives = open_directory_archives(&mod_path)?;
        set.archives.append(&mut mod_archives);
        set.mod_dir = Some(mod_path);
        set.fs_game.clone_from(&mod_name);
        for extra_dir in extra_dirs {
            if let Some(extra_mod) = resolve_mod_dir(extra_dir, &mod_name) {
                append_extra_pk3s(&mut set, &extra_mod);
            }
        }
        Ok(set)
    }

    /// Active `fs_game` mod name (empty string for vanilla `baseq3`).
    #[must_use]
    pub fn fs_game(&self) -> &str {
        &self.fs_game
    }

    /// Parent Quake III Arena install directory containing `baseq3/` and sibling mod
    /// directories (e.g. `missionpack/`, `cpma/`, `osp/`, `defrag/`), if known.
    #[must_use]
    pub fn root_dir(&self) -> Option<&Path> {
        self.root_dir.as_deref()
    }

    /// Mounted `fs_game` mod directory on disk, if a mod is active.
    #[must_use]
    pub fn mod_dir(&self) -> Option<&Path> {
        self.mod_dir.as_deref()
    }

    /// Discover installed sibling mod directories under [`Self::root_dir`], returning
    /// sorted `(dir_name, description)` pairs matching authentic ioquake3 `FS_GetModList`
    /// (`code/qcommon/files.c`).
    ///
    /// Excludes `baseq3` and hidden directories starting with `.`. A sibling directory
    /// qualifies as a mod when it contains at least one `.pk3` file or `.pk3dir`
    /// subdirectory. Reads an optional `description.txt` inside each mod directory,
    /// falling back to `dir_name` when absent or empty.
    #[must_use]
    pub fn discover_mods(&self) -> Vec<(String, String)> {
        let Some(root_dir) = self.root_dir.as_deref() else {
            return Vec::new();
        };
        let Ok(entries) = fs::read_dir(root_dir) else {
            return Vec::new();
        };
        let mut candidates: Vec<(String, PathBuf)> = Vec::new();
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if name.starts_with('.') || name.eq_ignore_ascii_case("baseq3") {
                continue;
            }
            if !dir_has_pk3_or_pk3dir(&path) {
                continue;
            }
            candidates.push((name, path));
        }
        candidates.sort_by(|(a, _), (b, _)| {
            a.to_ascii_lowercase()
                .cmp(&b.to_ascii_lowercase())
                .then_with(|| a.cmp(b))
        });
        let mut seen = HashSet::new();
        let mut mods = Vec::with_capacity(candidates.len());
        for (name, path) in candidates {
            if seen.insert(name.to_ascii_lowercase()) {
                let description = read_mod_description(&path, &name);
                mods.push((name, description));
            }
        }
        mods
    }

    /// Open and hot-add a single `.pk3` archive to this [`PakSet`] at highest
    /// search priority, returning its signed 32-bit ioquake3 pak checksum
    /// (`pack->checksum` in `code/qcommon/files.c`).
    ///
    /// If an archive with the same filename (case-insensitive) and checksum is
    /// already loaded, no duplicate entry is appended.
    ///
    /// # Errors
    ///
    /// Returns an error if `path` does not have a `.pk3` extension or fails I/O /
    /// ZIP central-directory parsing.
    pub fn add_pk3_file(&mut self, path: &Path) -> Result<i32, AssetError> {
        let is_pk3 = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("pk3"));
        if !is_pk3 {
            return err(format!(
                "{}: expected a .pk3 archive extension",
                path.display()
            ));
        }
        let archive = PakArchive::open(path)?;
        let checksum = archive.checksum();
        let already_loaded = self.archives.iter().any(|existing| {
            existing.checksum() == checksum && existing.name.eq_ignore_ascii_case(&archive.name)
        });
        if !already_loaded {
            self.archives.push(archive);
            if self.fs_game.is_empty() {
                self.base_archive_count = self.archives.len();
            }
        }
        Ok(checksum)
    }

    /// Compute the signed 32-bit ioquake3 ZIP checksum (`pack->checksum`) of an
    /// on-disk `.pk3` file (`FS_CompareZipChecksum` in `code/qcommon/files.c`).
    ///
    /// # Errors
    ///
    /// Returns an error if `path` cannot be read or is not a valid ZIP/`.pk3` archive.
    pub fn zip_file_checksum(path: &Path) -> Result<i32, AssetError> {
        let archive = PakArchive::open(path)?;
        Ok(archive.checksum())
    }

    /// Read a single entry directly from a specific on-disk `.pk3` archive.
    ///
    /// # Errors
    ///
    /// Returns an error if `path` cannot be opened as a valid ZIP/`.pk3` archive or if
    /// decompressing `entry_name` fails.
    pub fn read_file_from_pk3(
        path: &Path,
        entry_name: &str,
    ) -> Result<Option<Vec<u8>>, AssetError> {
        let archive = PakArchive::open(path)?;
        let normalized = normalize_name(entry_name);
        archive.read(&normalized)
    }

    /// Whether any loaded archive matches the signed 32-bit ioquake3 pak checksum.
    #[must_use]
    pub fn has_pak_checksum(&self, checksum: i32) -> bool {
        self.archives
            .iter()
            .any(|archive| archive.checksum() == checksum)
    }

    /// Whether any loaded archive has the given `.pk3` stem (case-insensitive,
    /// with or without `.pk3`).
    #[must_use]
    pub fn has_pak_stem(&self, stem: &str) -> bool {
        let target = stem
            .strip_suffix(".pk3")
            .or_else(|| stem.strip_suffix(".PK3"))
            .unwrap_or(stem);
        self.archives.iter().any(|archive| {
            let loaded_stem = Path::new(&archive.name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(archive.name.as_str());
            loaded_stem.eq_ignore_ascii_case(target)
        })
    }

    /// Signed 32-bit ioquake3 pak checksums (`pack->checksum`) of all loaded
    /// archives, in load order.
    #[must_use]
    pub fn archive_checksums(&self) -> Vec<i32> {
        self.archives.iter().map(PakArchive::checksum).collect()
    }

    pub(crate) fn empty() -> Self {
        Self {
            basedir: None,
            root_dir: None,
            mod_dir: None,
            fs_game: String::new(),
            base_archive_count: 0,
            archives: Vec::new(),
        }
    }

    /// Base directory from which this archive set was opened, if any.
    pub fn basedir(&self) -> Option<&Path> {
        self.basedir.as_deref()
    }

    /// Append the archives from `basedir` (in filename order) and return their
    /// range in the combined archive list. Missing/no-pk3 directories yield an
    /// empty range; I/O and ZIP errors are reported.
    pub(crate) fn append_directory(&mut self, basedir: &Path) -> Result<Range<usize>, AssetError> {
        let mut archives = open_directory_archives(basedir)?;
        let start = self.archives.len();
        let count = archives.len();
        self.archives.append(&mut archives);
        if self.fs_game.is_empty() {
            self.base_archive_count = self.archives.len();
        }
        Ok(start..start + count)
    }

    /// Number of loaded `.pk3` archives.
    pub fn archive_count(&self) -> usize {
        self.archives.len()
    }

    /// File names of loaded `.pk3` archives, in load order.
    pub fn archive_names(&self) -> Vec<String> {
        self.archives
            .iter()
            .map(|archive| archive.name.clone())
            .collect()
    }

    /// Read a loose file from the active mod directory (if any), falling back to
    /// [`Self::basedir`] (case- and separator-insensitive, rejecting path traversal).
    ///
    /// # Errors
    ///
    /// Returns an error if the loose file exists but cannot be read.
    pub fn read_loose_file(&self, entry_name: &str) -> Result<Option<Vec<u8>>, AssetError> {
        if let Some(bytes) = self.read_mod_loose_file(entry_name)? {
            return Ok(Some(bytes));
        }
        self.read_base_loose_file(entry_name)
    }

    fn read_mod_loose_file(&self, entry_name: &str) -> Result<Option<Vec<u8>>, AssetError> {
        let Some(mod_dir) = self.mod_dir.as_deref() else {
            return Ok(None);
        };
        let Some(path) = resolve_loose_path(mod_dir, entry_name) else {
            return Ok(None);
        };
        let bytes =
            fs::read(&path).map_err(|e| AssetError(format!("read {}: {e}", path.display())))?;
        Ok(Some(bytes))
    }

    fn read_base_loose_file(&self, entry_name: &str) -> Result<Option<Vec<u8>>, AssetError> {
        let Some(basedir) = self.basedir.as_deref() else {
            return Ok(None);
        };
        let Some(path) = resolve_loose_path(basedir, entry_name) else {
            return Ok(None);
        };
        let bytes =
            fs::read(&path).map_err(|e| AssetError(format!("read {}: {e}", path.display())))?;
        Ok(Some(bytes))
    }

    /// Read one file following authentic ioquake3 `FS_FOpenFileRead` precedence:
    ///
    /// 1. Loose files in the active `fs_game` mod directory (if mounted)
    /// 2. `.pk3` archives in the active `fs_game` mod directory
    /// 3. Loose files in `baseq3`
    /// 4. `.pk3` archives in `baseq3`
    ///
    /// # Errors
    ///
    /// Returns an error on loose-file I/O or archive decompression errors.
    pub fn read_file_with_loose(&self, entry_name: &str) -> Result<Option<Vec<u8>>, AssetError> {
        if let Some(bytes) = self.read_mod_loose_file(entry_name)? {
            return Ok(Some(bytes));
        }
        let base_end = self.base_archive_count.min(self.archives.len());
        if base_end < self.archives.len()
            && let Some(bytes) =
                self.read_file_in_range(base_end..self.archives.len(), entry_name)?
        {
            return Ok(Some(bytes));
        }
        if let Some(bytes) = self.read_base_loose_file(entry_name)? {
            return Ok(Some(bytes));
        }
        self.read_file_in_range(0..base_end, entry_name)
    }

    /// Read one file from the highest-priority active mod loose file or `.pk3` archive
    /// containing it.
    ///
    /// Active `fs_game` loose files and `.pk3` archives override `baseq3` archives, and
    /// later `.pk3` files override earlier ones, matching Quake search-path order.
    ///
    /// # Errors
    ///
    /// Returns an error on I/O or decompression errors.
    pub fn read_file(&self, entry_name: &str) -> Result<Option<Vec<u8>>, AssetError> {
        if let Some(bytes) = self.read_mod_loose_file(entry_name)? {
            return Ok(Some(bytes));
        }
        self.read_file_in_range(0..self.archives.len(), entry_name)
    }

    /// Read one file strictly from the base `baseq3` `.pk3` archives (bypassing any
    /// mounted `fs_game` mod overlay), useful as a safe fallback for `vm/ui.qvm`.
    ///
    /// # Errors
    ///
    /// Returns an error on archive decompression errors.
    pub fn read_base_file(&self, entry_name: &str) -> Result<Option<Vec<u8>>, AssetError> {
        let base_end = self.base_archive_count.min(self.archives.len());
        self.read_file_in_range(0..base_end, entry_name)
    }

    pub(crate) fn read_file_in_range(
        &self,
        archives: Range<usize>,
        entry_name: &str,
    ) -> Result<Option<Vec<u8>>, AssetError> {
        let Some(slice) = self.archives.get(archives) else {
            return Ok(None);
        };
        for archive in slice.iter().rev() {
            if let Some(bytes) = archive.read(entry_name)? {
                return Ok(Some(bytes));
            }
        }
        Ok(None)
    }

    /// Whether the active mod directory (loose files) or any loaded archive contains
    /// `entry_name` (case- and separator-insensitive).
    pub fn contains_file(&self, entry_name: &str) -> bool {
        if self
            .mod_dir
            .as_deref()
            .is_some_and(|dir| resolve_loose_path(dir, entry_name).is_some())
        {
            return true;
        }
        self.contains_file_in_range(0..self.archives.len(), entry_name)
    }

    pub(crate) fn contains_file_in_range(&self, archives: Range<usize>, entry_name: &str) -> bool {
        self.archives
            .get(archives)
            .is_some_and(|slice| slice.iter().any(|archive| archive.contains(entry_name)))
    }

    /// List files in archive directory `dir` (and loose files in the active `fs_game`
    /// mod directory, if any) matching `ext`.
    ///
    /// Results mirror `FS_GetFileList`: names are relative to `dir` (basenames),
    /// directory entries are skipped, extension matching is case-insensitive
    /// (empty matches all), duplicates are removed keeping the highest-priority
    /// occurrence, and the result is sorted with [`path_cmp`].
    pub fn file_list(&self, dir: &str, ext: &str) -> Vec<String> {
        let mut names = file_list_from_archives(&self.archives, dir, ext);
        if let Some(mod_dir) = self.mod_dir.as_deref() {
            let loose = loose_file_list(mod_dir, dir, ext);
            if !loose.is_empty() {
                let mut seen: HashSet<String> =
                    names.iter().map(|n| n.to_ascii_lowercase()).collect();
                for name in loose {
                    if seen.insert(name.to_ascii_lowercase()) {
                        names.push(name);
                    }
                }
                names.sort_by(|a, b| {
                    let order = path_cmp(a.as_bytes(), b.as_bytes());
                    if order == 0 { a.cmp(b) } else { order.cmp(&0) }
                });
            }
        }
        names
    }

    /// List all unique files across the active mod directory and loaded archives whose
    /// normalized path matches `filter` using Quake III `Com_FilterPath` wildcards (`fdir`).
    #[must_use]
    pub fn filtered_file_list(&self, filter: &str) -> Vec<String> {
        let filter_bytes = filter.as_bytes();
        let mut seen: HashSet<String> = HashSet::new();
        let mut names: Vec<String> = Vec::new();
        if let Some(mod_dir) = self.mod_dir.as_deref() {
            collect_loose_filtered_files(mod_dir, "", filter_bytes, &mut seen, &mut names);
        }
        for archive in self.archives.iter().rev() {
            for entry_name in archive.entries_lower.values() {
                let entry_norm = normalize_name(entry_name);
                if entry_norm.ends_with('/') {
                    continue;
                }
                if !com_filter_path(filter_bytes, entry_norm.as_bytes(), false) {
                    continue;
                }
                if seen.insert(entry_norm) {
                    names.push(entry_name.clone());
                }
            }
        }
        names.sort_by(|a, b| {
            let order = path_cmp(a.as_bytes(), b.as_bytes());
            if order == 0 { a.cmp(b) } else { order.cmp(&0) }
        });
        names
    }

    pub(crate) fn file_list_in_range(
        &self,
        archives: Range<usize>,
        dir: &str,
        ext: &str,
    ) -> Vec<String> {
        self.archives
            .get(archives)
            .map_or_else(Vec::new, |slice| file_list_from_archives(slice, dir, ext))
    }

    /// Load the first matching texture image for a shader path.
    ///
    /// # Errors
    ///
    /// Returns an error on I/O or decompression errors.
    pub fn load_texture(&self, shader: &str) -> Result<Option<Vec<u8>>, AssetError> {
        let lower = shader.to_ascii_lowercase();
        let mut base = shader;
        let has_ext = [".tga", ".jpg", ".png", ".jpeg"]
            .iter()
            .any(|ext| lower.ends_with(ext));
        if has_ext {
            if let Some(bytes) = self.read_file(shader)? {
                return Ok(Some(bytes));
            }
            if let Some(dot) = shader.rfind('.') {
                base = &shader[..dot];
            }
        }
        for ext in [".tga", ".jpg", ".png", ".jpeg"] {
            let entry = format!("{base}{ext}");
            if let Some(bytes) = self.read_file(&entry)? {
                return Ok(Some(bytes));
            }
        }
        Ok(None)
    }

    /// Parse all `*.shader` scripts into shader-name metadata.
    ///
    /// # Errors
    ///
    /// Returns an error on I/O or decompression errors.
    pub fn shader_info(&self) -> Result<HashMap<String, ShaderInfo>, AssetError> {
        let mut out = HashMap::new();
        for archive in &self.archives {
            let script_names: Vec<String> = archive
                .entries
                .keys()
                .filter(|name| name.to_ascii_lowercase().ends_with(".shader"))
                .cloned()
                .collect();
            for name in script_names {
                if let Some(bytes) = archive.read(&name)? {
                    parse_shader_scripts(&bytes, &mut out);
                }
            }
        }
        if let Some(mod_dir) = self.mod_dir.as_deref() {
            let mut loose_shaders = loose_file_list(mod_dir, "scripts", ".shader");
            loose_shaders.sort_by(|a, b| {
                let order = path_cmp(a.as_bytes(), b.as_bytes());
                if order == 0 { a.cmp(b) } else { order.cmp(&0) }
            });
            for name in loose_shaders {
                let rel = format!("scripts/{name}");
                if let Some(bytes) = self.read_mod_loose_file(&rel)? {
                    parse_shader_scripts(&bytes, &mut out);
                }
            }
        }
        Ok(out)
    }

    /// Load `maps/<map>.bsp` from the archive set.
    ///
    /// # Errors
    ///
    /// Returns an error on I/O or decompression errors, or a missing map.
    pub fn load_bsp(&self, map_name: &str) -> Result<Vec<u8>, AssetError> {
        let has_bsp_ext = std::path::Path::new(map_name)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("bsp"));
        let entry = if has_bsp_ext {
            format!("maps/{map_name}")
        } else {
            format!("maps/{map_name}.bsp")
        };
        match self.read_file(&entry)? {
            Some(bytes) => Ok(bytes),
            None => err(format!("map not found in pk3 archives: {entry}")),
        }
    }

    /// Build the authentic Quake III `cp <serverId> <cgame> <ui> @ <refs...> <encoded>`
    /// pure-server verification command (`CL_SendPureChecksums` + `FS_ReferencedPakPureChecksums`).
    ///
    /// Filters local archives against the space-separated `sv_paks` checksum list from
    /// `CS_SYSTEMINFO` when non-empty, locates the highest-priority archives containing
    /// `vm/cgame.qvm` and `vm/ui.qvm`, and computes the XOR-encoded checksum count expected
    /// by `SV_VerifyPaks_f`.
    #[must_use]
    pub fn pure_cp_command(
        &self,
        server_id: i32,
        checksum_feed: i32,
        sv_paks: &str,
    ) -> Option<String> {
        if self.archives.is_empty() {
            return None;
        }
        let server_checksums: HashSet<i32> = sv_paks
            .split_whitespace()
            .filter_map(|tok| tok.parse::<i32>().ok())
            .collect();

        // Higher-priority archives come last in `self.archives` (e.g. pak8.pk3 overrides pak0.pk3).
        let allowed: Vec<&PakArchive> = if server_checksums.is_empty() {
            self.archives.iter().rev().collect()
        } else {
            let matched: Vec<&PakArchive> = self
                .archives
                .iter()
                .rev()
                .filter(|arc| server_checksums.contains(&arc.checksum()))
                .collect();
            if matched.is_empty() {
                self.archives.iter().rev().collect()
            } else {
                matched
            }
        };

        let cgame_chk = allowed
            .iter()
            .copied()
            .find(|arc| arc.contains("vm/cgame.qvm"))
            .or_else(|| {
                self.archives
                    .iter()
                    .rev()
                    .find(|arc| arc.contains("vm/cgame.qvm"))
            })
            .map_or(0, |arc| arc.pure_checksum(checksum_feed));
        let ui_chk = allowed
            .iter()
            .copied()
            .find(|arc| arc.contains("vm/ui.qvm"))
            .or_else(|| {
                self.archives
                    .iter()
                    .rev()
                    .find(|arc| arc.contains("vm/ui.qvm"))
            })
            .map_or(0, |arc| arc.pure_checksum(checksum_feed));

        let mut seen_pure = HashSet::new();
        let mut refs = Vec::new();
        let mut encoded = checksum_feed;
        for arc in &allowed {
            let pure = arc.pure_checksum(checksum_feed);
            if seen_pure.insert(pure) {
                refs.push(pure);
                encoded ^= pure;
            }
        }
        encoded ^= i32::try_from(refs.len()).unwrap_or(0);

        let mut cmd = format!("cp {server_id} {cgame_chk} {ui_chk} @ ");
        for pure in refs {
            let _ = write!(cmd, "{pure} ");
        }
        let _ = write!(cmd, "{encoded} ");
        Some(cmd)
    }
}

fn clean_path(token: &str) -> String {
    token.trim_matches('"').to_string()
}

fn record_fallback_map(info: &mut ShaderInfo, target: &str) {
    if target.starts_with('$') || target.starts_with('*') {
        return;
    }
    if info.map_image.is_none() {
        info.map_image = Some(target.to_string());
    } else if info.map_image2.is_none() && info.map_image.as_deref() != Some(target) {
        info.map_image2 = Some(target.to_string());
    }
}

fn parse_rgb_gen(token: &str) -> RgbGen {
    match token.to_ascii_lowercase().as_str() {
        "identitylighting" | "identity_lighting" => RgbGen::IdentityLighting,
        "entity" => RgbGen::Entity,
        "oneminusentity" | "one_minus_entity" => RgbGen::OneMinusEntity,
        "vertex" => RgbGen::Vertex,
        "oneminusvertex" | "one_minus_vertex" => RgbGen::OneMinusVertex,
        "wave" => RgbGen::Wave,
        "exactvertex" | "exact_vertex" => RgbGen::ExactVertex,
        "exactentity" | "exact_entity" => RgbGen::ExactEntity,
        "custom" => RgbGen::Custom,
        _ => RgbGen::Identity,
    }
}

fn parse_alpha_gen(token: &str) -> AlphaGen {
    match token.to_ascii_lowercase().as_str() {
        "wave" => AlphaGen::Wave,
        "oneminusentity" | "one_minus_entity" => AlphaGen::OneMinusEntity,
        "entity" => AlphaGen::Entity,
        "vertex" => AlphaGen::Vertex,
        "oneminusvertex" | "one_minus_vertex" => AlphaGen::OneMinusVertex,
        "custom" => AlphaGen::Custom,
        _ => AlphaGen::Identity,
    }
}

fn parse_tc_gen(token: &str) -> TcGen {
    match token.to_ascii_lowercase().as_str() {
        "lightmap" => TcGen::Lightmap,
        "identity" => TcGen::Identity,
        "environment" => TcGen::Environment,
        "vector" => TcGen::Vector,
        _ => TcGen::Texture,
    }
}

fn parse_blend_args(args: &[&str]) -> (BlendFactor, BlendFactor) {
    let Some(first) = args.first() else {
        return (BlendFactor::One, BlendFactor::Zero);
    };
    match first.trim_matches('"').to_ascii_lowercase().as_str() {
        "add" | "gl_add" => return (BlendFactor::One, BlendFactor::One),
        "blend" => return (BlendFactor::SrcAlpha, BlendFactor::OneMinusSrcAlpha),
        "filter" => return (BlendFactor::DstColor, BlendFactor::Zero),
        _ => {}
    }
    let src = BlendFactor::parse(first).unwrap_or_default();
    let dst = args
        .get(1)
        .and_then(|token| BlendFactor::parse(token))
        .unwrap_or(BlendFactor::Zero);
    (src, dst)
}

fn parse_shader_top_level(statement: &str, info: &mut ShaderInfo) {
    let mut parts = statement.split_whitespace();
    let Some(directive) = parts.next() else {
        return;
    };
    if directive.eq_ignore_ascii_case("qer_editorimage") {
        if let Some(path) = parts.next() {
            info.editor_image = Some(clean_path(path));
        }
    } else if directive.eq_ignore_ascii_case("surfaceparm") {
        if let Some(name) = parts.next() {
            let name = clean_path(name).to_ascii_lowercase();
            info.surfaceparms.push(name.clone());
            match name.as_str() {
                "nodraw" => info.nodraw = true,
                "fog" => {
                    // Fog volumes are skipped as opaque geometry until the
                    // volumetric fog pass exists; keeps existing behavior.
                    info.fog = true;
                    info.nodraw = true;
                }
                "sky" => info.sky = true,
                "trans" => info.transparent = true,
                _ => {}
            }
        }
    } else if directive.eq_ignore_ascii_case("skyparms") {
        let mut sky_parms = SkyParms::default();
        if let Some(outer) = parts.next()
            && outer != "-"
        {
            sky_parms.outerbox = Some(clean_path(outer));
        }
        if let Some(height) = parts.next()
            && let Ok(height) = height.trim_matches('"').parse::<f32>()
        {
            sky_parms.cloud_height = height;
        }
        if let Some(inner) = parts.next()
            && inner != "-"
        {
            sky_parms.innerbox = Some(clean_path(inner));
        }
        info.skyparms = Some(sky_parms);
        info.sky = true;
    } else if directive.eq_ignore_ascii_case("cull")
        && let Some(mode) = parts.next()
    {
        match mode.to_ascii_lowercase().as_str() {
            "none" | "disable" | "twosided" => info.cull_none = true,
            "back" | "front" => info.cull_none = false,
            _ => {}
        }
    }
}

fn parse_shader_stage(statement: &str, stage: &mut ShaderStage, info: &mut ShaderInfo) {
    let mut parts = statement.split_whitespace();
    let Some(directive) = parts.next() else {
        return;
    };
    if directive.eq_ignore_ascii_case("map") {
        let Some(path) = parts.next() else {
            return;
        };
        let path = clean_path(path);
        if path.eq_ignore_ascii_case("$lightmap") {
            stage.is_lightmap = true;
        } else if path.eq_ignore_ascii_case("$whiteimage")
            || path.eq_ignore_ascii_case("$white")
            || path.eq_ignore_ascii_case("*white")
        {
            stage.is_white = true;
        } else if path.eq_ignore_ascii_case("$none") {
            stage.is_none = true;
        }
        if !path.starts_with('$') && !path.starts_with('*') {
            if stage.map_image.is_none() {
                stage.map_image = Some(path.clone());
            }
            record_fallback_map(info, &path);
        }
    } else if directive.eq_ignore_ascii_case("animMap") {
        if let Some(freq) = parts.next() {
            stage.anim_freq = freq.trim_matches('"').parse::<f32>().unwrap_or(0.0);
        }
        let frames: Vec<String> = parts
            .map(clean_path)
            .filter(|path| !path.is_empty() && !path.starts_with('$') && !path.starts_with('*'))
            .collect();
        if let Some(first) = frames.first() {
            stage.map_image = Some(first.clone());
            record_fallback_map(info, first);
        }
        stage.anim_frames = frames;
    } else if directive.eq_ignore_ascii_case("blendfunc") {
        let args: Vec<&str> = parts.collect();
        let (src, dst) = parse_blend_args(&args);
        stage.blend_src = src.clone();
        stage.blend_dst = dst.clone();
        stage.blend_func_set = true;
        if src == BlendFactor::One && dst == BlendFactor::One {
            info.blend_add = true;
            info.transparent = true;
        } else if !(src == BlendFactor::One && dst == BlendFactor::Zero) {
            info.transparent = true;
        }
    } else if directive.eq_ignore_ascii_case("rgbgen") {
        if let Some(mode) = parts.next() {
            stage.rgb_gen = parse_rgb_gen(mode);
        }
    } else if directive.eq_ignore_ascii_case("alphagen") {
        if let Some(mode) = parts.next() {
            stage.alpha_gen = parse_alpha_gen(mode);
        }
    } else if directive.eq_ignore_ascii_case("tcgen") {
        if let Some(mode) = parts.next() {
            stage.tc_gen = parse_tc_gen(mode);
        }
    } else if directive.eq_ignore_ascii_case("tcmod") {
        let args: Vec<&str> = parts.collect();
        if let Some(modifier) = TcMod::parse(&args) {
            stage.tc_mods.push(modifier);
        }
    } else if directive.eq_ignore_ascii_case("depthwrite") {
        stage.depth_write = true;
    } else if directive.eq_ignore_ascii_case("alphafunc") {
        info.transparent = true;
    }
}

struct ShaderScriptParser<'a> {
    out: &'a mut HashMap<String, ShaderInfo>,
    current_name: Option<String>,
    current_info: Option<ShaderInfo>,
    current_stage: Option<ShaderStage>,
}

impl<'a> ShaderScriptParser<'a> {
    fn new(out: &'a mut HashMap<String, ShaderInfo>) -> Self {
        Self {
            out,
            current_name: None,
            current_info: None,
            current_stage: None,
        }
    }

    fn statement(&mut self, statement: &str) {
        match statement {
            "{" => {
                if self.current_name.is_some() && self.current_info.is_none() {
                    self.current_info = Some(ShaderInfo::default());
                } else if self.current_info.is_some() && self.current_stage.is_none() {
                    self.current_stage = Some(ShaderStage::default());
                }
            }
            "}" => {
                if let Some(stage) = self.current_stage.take() {
                    if let Some(info) = self.current_info.as_mut() {
                        info.stages.push(stage);
                    }
                } else if let (Some(name), Some(info)) =
                    (self.current_name.take(), self.current_info.take())
                {
                    self.out.insert(name, info);
                }
            }
            _ => {
                if self.current_name.is_none() {
                    self.current_name = Some(statement.to_string());
                } else if let Some(stage) = self.current_stage.as_mut() {
                    if let Some(info) = self.current_info.as_mut() {
                        parse_shader_stage(statement, stage, info);
                    }
                } else if let Some(info) = self.current_info.as_mut() {
                    parse_shader_top_level(statement, info);
                }
            }
        }
    }
}

fn parse_shader_scripts(bytes: &[u8], out: &mut HashMap<String, ShaderInfo>) {
    let text = String::from_utf8_lossy(bytes);
    let mut parser = ShaderScriptParser::new(out);
    for raw_line in text.lines() {
        let line = raw_line.split("//").next().unwrap_or("");
        let mut rest = line;
        while let Some(pos) = rest.find(['{', '}']) {
            let before = rest[..pos].trim();
            if !before.is_empty() {
                parser.statement(before);
            }
            parser.statement(&rest[pos..=pos]);
            rest = &rest[pos + 1..];
        }
        let tail = rest.trim();
        if !tail.is_empty() {
            parser.statement(tail);
        }
    }
}

#[cfg(test)]
pub(crate) mod test_zip {
    fn push_u16(out: &mut Vec<u8>, value: u16) {
        out.extend_from_slice(&value.to_le_bytes());
    }

    fn push_u32(out: &mut Vec<u8>, value: u32) {
        out.extend_from_slice(&value.to_le_bytes());
    }

    /// Build a ZIP archive of uncompressed stored entries for tests.
    pub(crate) fn make_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let name_bytes = name.as_bytes();
            let data_len = u32::try_from(data.len()).unwrap_or(0);
            let name_len = u16::try_from(name_bytes.len()).unwrap_or(0);
            let local_offset = u32::try_from(out.len()).unwrap_or(0);
            push_u32(&mut out, 0x0403_4b50);
            push_u16(&mut out, 20);
            push_u16(&mut out, 0);
            push_u16(&mut out, 0);
            push_u16(&mut out, 0);
            push_u16(&mut out, 0);
            push_u32(&mut out, 0);
            push_u32(&mut out, data_len);
            push_u32(&mut out, data_len);
            push_u16(&mut out, name_len);
            push_u16(&mut out, 0);
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(data);

            push_u32(&mut central, 0x0201_4b50);
            push_u16(&mut central, 20);
            push_u16(&mut central, 20);
            push_u16(&mut central, 0);
            push_u16(&mut central, 0);
            push_u16(&mut central, 0);
            push_u16(&mut central, 0);
            push_u32(&mut central, 0);
            push_u32(&mut central, data_len);
            push_u32(&mut central, data_len);
            push_u16(&mut central, name_len);
            push_u16(&mut central, 0);
            push_u16(&mut central, 0);
            push_u16(&mut central, 0);
            push_u16(&mut central, 0);
            push_u32(&mut central, 0);
            push_u32(&mut central, local_offset);
            central.extend_from_slice(name_bytes);
        }
        let cd_offset = u32::try_from(out.len()).unwrap_or(0);
        let cd_size = u32::try_from(central.len()).unwrap_or(0);
        let count = u16::try_from(entries.len()).unwrap_or(0);
        out.extend_from_slice(&central);
        push_u32(&mut out, 0x0605_4b50);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u16(&mut out, count);
        push_u16(&mut out, count);
        push_u32(&mut out, cd_size);
        push_u32(&mut out, cd_offset);
        push_u16(&mut out, 0);
        out
    }
}

#[cfg(test)]
mod vfs_tests {
    use super::test_zip::make_stored_zip;
    use super::*;

    #[test]
    fn synthetic_pak_set_metadata_contains_and_file_list() {
        let dir = std::env::temp_dir().join(format!("ioq3_pak_vfs_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create pak test dir");
        let pak0 = make_stored_zip(&[
            ("scripts/", b""),
            ("scripts/Old.Arena", b"old"),
            ("scripts/b.arena", b"b0"),
            ("scripts/sub/nested.arena", b"nested"),
            ("root.txt", b"root0"),
            ("dup.txt", b"low"),
        ]);
        let pak1 = make_stored_zip(&[
            ("scripts/B.arena", b"b1"),
            ("scripts/gfx.shader", b"shader"),
            ("DUP.TXT", b"high"),
        ]);
        fs::write(dir.join("pak0.pk3"), pak0).expect("write pak0");
        fs::write(dir.join("pak1.pk3"), pak1).expect("write pak1");

        let set = PakSet::open(&dir).expect("open synthetic paks");
        assert_eq!(set.archive_count(), 2, "archive count");
        assert_eq!(
            set.archive_names(),
            vec!["pak0.pk3".to_string(), "pak1.pk3".to_string()],
            "archive names sorted"
        );
        assert!(set.contains_file("scripts/old.arena"), "case-insensitive");
        assert!(
            set.contains_file("SCRIPTS\\OLD.ARENA"),
            "separator-insensitive"
        );
        assert!(!set.contains_file("scripts/missing.arena"), "missing");
        assert_eq!(
            set.read_file("scripts/b.arena").expect("read b"),
            Some(b"b1".to_vec()),
            "later pak wins case-insensitively"
        );
        assert_eq!(
            set.read_file("DUP.TXT").expect("read dup"),
            Some(b"high".to_vec()),
            "later pak wins"
        );

        let arenas = set.file_list("scripts", ".arena");
        assert_eq!(
            arenas,
            vec!["B.arena".to_string(), "Old.Arena".to_string()],
            "dedup keeps latest casing, basenames only, sorted"
        );
        let arenas_upper_dir = set.file_list("SCRIPTS/", ".ARENA");
        assert_eq!(arenas_upper_dir, arenas, "dir/ext case-insensitive");
        let all_scripts = set.file_list("scripts", "");
        assert!(
            all_scripts.contains(&"B.arena".to_string()),
            "all ext arena"
        );
        assert!(
            all_scripts.contains(&"Old.Arena".to_string()),
            "all ext old arena"
        );
        assert!(
            all_scripts.contains(&"gfx.shader".to_string()),
            "all ext shader"
        );
        assert!(
            all_scripts.iter().all(|name| !name.contains('/')),
            "no subdir files"
        );
        let root_txt = set.file_list("", ".TXT");
        assert_eq!(
            root_txt,
            vec!["DUP.TXT".to_string(), "root.txt".to_string()],
            "root listing dedup and sort"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn asset_pak_set_metadata_and_listing() {
        let basedir = Path::new(DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            return;
        }
        let paks = PakSet::open(basedir).expect("open baseq3 paks");
        assert!(paks.archive_count() >= 10, "expected at least 10 paks");
        let names = paks.archive_names();
        assert!(names.contains(&"pak0.pk3".to_string()), "pak0 present");
        assert!(names.contains(&"twpak0.pk3".to_string()), "twpak0 present");
        assert!(paks.contains_file("scripts/arenas.txt"), "arenas.txt");
        assert!(
            paks.contains_file("SCRIPTS/ARENAS.TXT"),
            "arenas case-insensitive"
        );
        assert!(!paks.contains_file("scripts/does_not_exist.txt"), "missing");
        let read = paks
            .read_file("scripts/arenas.txt")
            .expect("read arenas.txt");
        assert!(
            read.is_some_and(|bytes| !bytes.is_empty()),
            "arenas.txt nonempty"
        );

        let arenas = paks.file_list("scripts", ".arena");
        assert!(
            arenas.contains(&"q3tourney6_ctf.arena".to_string()),
            "expected q3tourney6_ctf.arena in {arenas:?}"
        );
        assert!(
            arenas.contains(&"promaps.arena".to_string()),
            "expected promaps.arena in {arenas:?}"
        );
        assert!(
            arenas.iter().all(|name| !name.contains('/')),
            "arena list basenames"
        );
        let shaders = paks.file_list("scripts", ".shader");
        assert!(
            shaders.contains(&"gfx.shader".to_string()),
            "expected gfx.shader in list"
        );
        let shaders_upper = paks.file_list("SCRIPTS/", ".SHADER");
        assert_eq!(shaders_upper, shaders, "case-insensitive dir/ext");
        let mut sorted = shaders.clone();
        sorted.sort_by(|a, b| path_cmp(a.as_bytes(), b.as_bytes()).cmp(&0));
        assert_eq!(shaders, sorted, "file_list sorted by path_cmp");
        let mut seen = HashSet::new();
        assert!(
            shaders
                .iter()
                .all(|name| seen.insert(name.to_ascii_lowercase())),
            "no duplicate shader names"
        );
    }
}

#[cfg(test)]
mod shader_parse_tests {
    use super::*;

    #[test]
    fn shader_script_parses_sky_trans_blend_and_anim_maps() {
        let script = br"
textures/skies/test
{
	surfaceparm sky
	qer_editorimage textures/skies/stars.tga
	{
		map textures/skies/layer1.tga
		tcMod scroll 0.05 0.1
	}
	{
		map textures/skies/layer2.jpg
		blendfunc GL_ONE GL_ONE
	}
}
textures/test/glass
{
	surfaceparm trans
	{
		map textures/test/glass.tga
		blendFunc GL_SRC_ALPHA GL_ONE_MINUS_SRC_ALPHA
	}
}
textures/test/flame
{
	{
		animMap 8 textures/test/f1.tga textures/test/f2.tga
		blendfunc add
	}
}
";
        let mut out = HashMap::new();
        parse_shader_scripts(script, &mut out);
        let sky = out.get("textures/skies/test").expect("sky shader");
        assert!(sky.sky);
        assert!(sky.blend_add);
        assert!(sky.transparent);
        assert_eq!(sky.map_image.as_deref(), Some("textures/skies/layer1.tga"));
        assert_eq!(sky.map_image2.as_deref(), Some("textures/skies/layer2.jpg"));
        let glass = out.get("textures/test/glass").expect("glass shader");
        assert!(glass.transparent);
        assert!(!glass.blend_add);
        let flame = out.get("textures/test/flame").expect("flame shader");
        assert_eq!(flame.map_image.as_deref(), Some("textures/test/f1.tga"));
        assert!(flame.blend_add);
    }

    #[test]
    fn blend_factor_and_tcmod_parse_directly() {
        assert_eq!(BlendFactor::parse("GL_ONE"), Some(BlendFactor::One));
        assert_eq!(
            BlendFactor::parse("one_minus_src_alpha"),
            Some(BlendFactor::OneMinusSrcAlpha)
        );
        assert_eq!(BlendFactor::parse("not_a_factor"), None);
        assert_eq!(
            TcMod::parse(&["scroll", "0.5", "0.25"]),
            Some(TcMod::Scroll {
                scroll: [0.5, 0.25]
            })
        );
        assert_eq!(
            TcMod::parse(&["tcMod", "rotate", "90"]),
            Some(TcMod::Rotate { speed: 90.0 })
        );
        assert_eq!(TcMod::parse(&["unknown", "1"]), None);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "single synthetic shader exercises every stage directive together"
    )]
    fn shader_parser_builds_full_multistage_metadata() {
        let script = br"
textures/test/full {
	qer_editorimage textures/test/editor.tga
	surfaceparm fog
	surfaceparm nomipmaps
	surfaceparm nopicmip
	cull none
	skyparms env/xnight2 384 env/inner
	{
		map $lightmap
		tcgen lightmap
		depthWrite
	}
	{
		map textures/test/base.tga
		blendFunc GL_DST_COLOR GL_ZERO
		tcMod scroll 0.1 0.2
		tcMod scale 2 3
		tcMod rotate 45
	}
	{
		animMap 8 textures/test/f1.tga textures/test/f2.tga
		blendfunc add
		rgbGen wave sin 0 1 0 1
		alphaGen wave
		tcgen environment
		tcMod turb 0 .5 0 9.6
		tcMod stretch sin .8 .2 0 .2
		alphaFunc GT0
	}
}
textures/test/culled
{
	cull disable
	surfaceparm sky
	{
		map textures/test/c.tga
		blendfunc blend
	}
}
";
        let mut out = HashMap::new();
        parse_shader_scripts(script, &mut out);
        let full = out.get("textures/test/full").expect("full shader");
        assert_eq!(full.stages.len(), 3);
        assert_eq!(
            full.editor_image.as_deref(),
            Some("textures/test/editor.tga")
        );
        assert!(full.fog);
        assert!(full.nodraw);
        assert!(full.cull_none);
        assert!(full.sky);
        assert_eq!(full.surfaceparms, vec!["fog", "nomipmaps", "nopicmip"]);
        assert_eq!(
            full.skyparms,
            Some(SkyParms {
                outerbox: Some("env/xnight2".to_string()),
                cloud_height: 384.0,
                innerbox: Some("env/inner".to_string()),
            })
        );
        assert_eq!(full.map_image.as_deref(), Some("textures/test/base.tga"));
        assert_eq!(full.map_image2.as_deref(), Some("textures/test/f1.tga"));
        assert!(full.transparent);
        assert!(full.blend_add);

        let lightmap = &full.stages[0];
        assert!(lightmap.is_lightmap);
        assert_eq!(lightmap.map_image, None);
        assert_eq!(lightmap.tc_gen, TcGen::Lightmap);
        assert!(lightmap.depth_write);
        assert!(!lightmap.blend_func_set);
        assert_eq!(lightmap.blend_src, BlendFactor::One);
        assert_eq!(lightmap.blend_dst, BlendFactor::Zero);

        let base = &full.stages[1];
        assert_eq!(base.map_image.as_deref(), Some("textures/test/base.tga"));
        assert!(base.blend_func_set);
        assert_eq!(base.blend_src, BlendFactor::DstColor);
        assert_eq!(base.blend_dst, BlendFactor::Zero);
        assert_eq!(
            base.tc_mods,
            vec![
                TcMod::Scroll { scroll: [0.1, 0.2] },
                TcMod::Scale { scale: [2.0, 3.0] },
                TcMod::Rotate { speed: 45.0 },
            ]
        );

        let anim = &full.stages[2];
        assert_eq!(
            anim.anim_frames,
            vec!["textures/test/f1.tga", "textures/test/f2.tga"]
        );
        assert!((anim.anim_freq - 8.0).abs() < f32::EPSILON);
        assert_eq!(anim.map_image.as_deref(), Some("textures/test/f1.tga"));
        assert!(anim.blend_func_set);
        assert_eq!(anim.blend_src, BlendFactor::One);
        assert_eq!(anim.blend_dst, BlendFactor::One);
        assert_eq!(anim.rgb_gen, RgbGen::Wave);
        assert_eq!(anim.alpha_gen, AlphaGen::Wave);
        assert_eq!(anim.tc_gen, TcGen::Environment);
        assert!(matches!(
            anim.tc_mods.as_slice(),
            [TcMod::Turb {
                amplitude: 0.0,
                frequency,
                phase: 0.0,
            }, TcMod::Stretch {
                amplitude: 0.8,
                waveform: 0.2,
            }] if (*frequency - 0.5).abs() < f32::EPSILON
        ));

        let culled = out.get("textures/test/culled").expect("culled shader");
        assert!(culled.cull_none);
        assert!(culled.sky);
        assert!(culled.transparent);
        assert!(!culled.blend_add);
        assert_eq!(culled.stages.len(), 1);
        assert_eq!(culled.stages[0].blend_src, BlendFactor::SrcAlpha);
        assert_eq!(culled.stages[0].blend_dst, BlendFactor::OneMinusSrcAlpha);
    }

    #[test]
    fn asset_shaders_parse_full_metadata() {
        let basedir = Path::new(DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            return;
        }
        let paks = PakSet::open(basedir).expect("open baseq3 paks");
        let shaders = paks.shader_info().expect("parse shader scripts");
        assert!(
            shaders.len() > 1000,
            "expected over 1000 shaders, got {}",
            shaders.len()
        );

        let tim_hell = shaders
            .get("textures/skies/tim_hell")
            .expect("tim_hell shader");
        assert!(tim_hell.sky);
        let skyparms = tim_hell.skyparms.as_ref().expect("tim_hell skyparms");
        assert!((skyparms.cloud_height - 384.0).abs() < f32::EPSILON);
        assert!(tim_hell.stages.len() >= 2);
        assert_eq!(
            tim_hell.map_image.as_deref(),
            Some("textures/skies/killsky_1.tga")
        );
        assert!(tim_hell.stages.iter().any(|stage| {
            stage.tc_mods.iter().any(|tc_mod| {
                matches!(tc_mod, TcMod::Scroll { scroll } if (scroll[0] - 0.05).abs() < 0.001)
            })
        }));

        let rust_trans = shaders
            .get("textures/gothic_trim/pitted_rust2_trans")
            .expect("pitted_rust2_trans shader");
        assert!(rust_trans.transparent);
        assert!(rust_trans.stages.len() >= 2);
        assert!(rust_trans.stages[0].is_lightmap);
        assert_eq!(rust_trans.stages[1].blend_src, BlendFactor::DstColor);
        assert_eq!(rust_trans.stages[1].blend_dst, BlendFactor::Zero);

        let flame = shaders
            .get("textures/sfx/flame1_hell")
            .expect("flame1_hell shader");
        assert!(flame.transparent);
        assert!(flame.blend_add);
        assert!(
            flame
                .stages
                .iter()
                .any(|stage| !stage.anim_frames.is_empty())
        );
        assert!(flame.stages[0].anim_frames.len() >= 2);

        let caulk = shaders.get("textures/common/caulk").expect("caulk shader");
        assert!(caulk.nodraw);
    }

    #[test]
    fn pure_cp_command_satisfies_sv_verify_paks_encoding() {
        let basedir = Path::new(DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            return;
        }
        let paks = PakSet::open(basedir).expect("open baseq3 paks");
        let server_id = 42_i32;
        let feed = 0x1234_5678_i32;
        let sv_paks: String = paks
            .archives
            .iter()
            .map(|a| a.checksum().to_string())
            .collect::<Vec<_>>()
            .join(" ");
        let cp = paks
            .pure_cp_command(server_id, feed, &sv_paks)
            .expect("pure cp command");
        let tokens: Vec<&str> = cp.split_whitespace().collect();
        assert!(
            tokens.len() >= 6,
            "cp command must have >= 6 tokens, got {tokens:?}"
        );
        assert_eq!(tokens[0], "cp");
        assert_eq!(tokens[1].parse::<i32>().ok(), Some(server_id));
        assert_eq!(tokens[4], "@");

        let ref_tokens = &tokens[5..tokens.len() - 1];
        let encoded_token: i32 = tokens[tokens.len() - 1].parse().expect("encoded checksum");
        let mut expected = feed;
        for tok in ref_tokens {
            let val: i32 = tok.parse().expect("ref checksum");
            expected ^= val;
        }
        expected ^= i32::try_from(ref_tokens.len()).expect("ref count");
        assert_eq!(
            encoded_token, expected,
            "encoded checksum must satisfy SV_VerifyPaks_f XOR check"
        );
    }

    #[test]
    fn hot_add_and_open_with_extra_dirs_mounts_downloaded_pk3() {
        let root = std::env::temp_dir().join(format!("ioq3_pak_hot_add_{}", std::process::id()));
        let base_dir = root.join("baseq3");
        let dl_dir = root.join("downloads");
        let dl_baseq3 = dl_dir.join("baseq3");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&base_dir).expect("create base dir");
        fs::create_dir_all(&dl_baseq3).expect("create downloads/baseq3 dir");

        let base_pak = super::test_zip::make_stored_zip(&[("maps/q3dm1.bsp", b"BASE")]);
        let custom_pak = super::test_zip::make_stored_zip(&[("maps/custom1.bsp", b"CUSTOM_BSP")]);
        fs::write(base_dir.join("pak0.pk3"), &base_pak).expect("write pak0");
        let custom_path = dl_baseq3.join("custom1.pk3");
        fs::write(&custom_path, &custom_pak).expect("write custom1");

        let mut paks = PakSet::open(&base_dir).expect("open base dir");
        assert!(
            !paks.contains_file("maps/custom1.bsp"),
            "custom map absent before hot-add"
        );
        let chk = paks.add_pk3_file(&custom_path).expect("hot-add custom1");
        assert!(paks.has_pak_checksum(chk), "checksum indexed after hot-add");
        assert!(paks.has_pak_stem("custom1"), "stem indexed after hot-add");
        assert_eq!(
            paks.load_bsp("custom1").expect("load hot-added bsp"),
            b"CUSTOM_BSP",
            "hot-added BSP readable"
        );
        // Adding same pak again is idempotent (no duplicate archive).
        let count_before = paks.archive_count();
        let _ = paks.add_pk3_file(&custom_path).expect("idempotent add");
        assert_eq!(
            paks.archive_count(),
            count_before,
            "duplicate add must not double-count archive"
        );

        let reopened =
            PakSet::open_with_extra_dirs(&base_dir, &[dl_dir.as_path()]).expect("open extra");
        assert_eq!(
            reopened.load_bsp("custom1").expect("reopened bsp"),
            b"CUSTOM_BSP",
            "open_with_extra_dirs loads downloads/baseq3/*.pk3"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn discover_game_basedir_prefers_explicit_then_env_then_cwd_then_exe_dir() {
        let root = std::env::temp_dir().join(format!(
            "ioq3_discover_basedir_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = fs::remove_dir_all(&root);
        let cwd_game = root.join("cwd_game");
        let exe_game = root.join("exe_game");
        let env_game = root.join("env_game");
        let explicit_game = root.join("explicit_game");
        let empty_dir = root.join("empty");
        for dir in [&cwd_game, &exe_game, &env_game, &explicit_game] {
            let b = dir.join("baseq3");
            fs::create_dir_all(&b).expect("create baseq3");
            let pak = super::test_zip::make_stored_zip(&[("maps/q3dm1.bsp", b"BSP")]);
            fs::write(b.join("pak0.pk3"), &pak).expect("write pak0.pk3");
        }
        fs::create_dir_all(&empty_dir).expect("create empty");

        // 1. Explicit wins over everything.
        assert_eq!(
            discover_game_basedir_with(
                Some(&explicit_game),
                Some(&env_game),
                Some(&cwd_game),
                Some(&exe_game),
                &[],
            )
            .expect("explicit"),
            explicit_game.join("baseq3")
        );

        // 2. Env var wins over cwd and exe_dir.
        assert_eq!(
            discover_game_basedir_with(
                None,
                Some(&env_game),
                Some(&cwd_game),
                Some(&exe_game),
                &[]
            )
            .expect("env"),
            env_game.join("baseq3")
        );

        // 3. CWD containing baseq3/pak0.pk3 wins over exe_dir.
        assert_eq!(
            discover_game_basedir_with(None, None, Some(&cwd_game), Some(&exe_game), &[])
                .expect("cwd"),
            cwd_game.join("baseq3")
        );

        // 4. Executable directory containing baseq3/pak0.pk3 works when launched from elsewhere.
        assert_eq!(
            discover_game_basedir_with(None, None, Some(&empty_dir), Some(&exe_game), &[])
                .expect("exe_dir"),
            exe_game.join("baseq3")
        );

        // 5. Missing assets everywhere returns an actionable error.
        let err = discover_game_basedir_with(None, None, Some(&empty_dir), Some(&empty_dir), &[])
            .expect_err("must fail when no baseq3 exists");
        assert!(
            err.to_string().contains("baseq3/pak0.pk3"),
            "error should explain how to supply game files: {err}"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_writable_gamedir_prefers_basedir_and_falls_back_to_homepath() {
        let root = std::env::temp_dir().join(format!(
            "ioq3_writable_gamedir_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = fs::remove_dir_all(&root);
        let install_baseq3 = root.join("q3").join("baseq3");
        let home_q3a = root.join("home_q3a");
        fs::create_dir_all(&install_baseq3).expect("create install baseq3");

        // Writable install baseq3 is chosen directly (portable Q3A layout).
        assert_eq!(
            resolve_writable_gamedir_with_home(Some(&install_baseq3), Some(&home_q3a), "baseq3"),
            install_baseq3
        );
        // Sibling mod directory resolves next to baseq3 under install root.
        assert_eq!(
            resolve_writable_gamedir_with_home(Some(&install_baseq3), Some(&home_q3a), "osp"),
            root.join("q3").join("osp")
        );
        // When basedir is absent (or unwritable), falls back to ~/.q3a/baseq3.
        assert_eq!(
            resolve_writable_gamedir_with_home(None, Some(&home_q3a), "baseq3"),
            home_q3a.join("baseq3")
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn default_q3_homepath_for_os_resolves_linux_macos_and_windows_paths() {
        let home = Path::new("/home/player");
        let mac_home = Path::new("/Users/player");
        let appdata = Path::new("C:/Users/player/AppData/Roaming");
        let profile = Path::new("C:/Users/player");
        let custom = Path::new("/custom/ioq3_home");

        // Explicit IOQ3_HOMEPATH override wins on every OS.
        for os in ["linux", "macos", "windows", "freebsd", "android"] {
            assert_eq!(
                default_q3_homepath_for_os(
                    os,
                    Some(custom),
                    Some(home),
                    Some(appdata),
                    Some(profile),
                ),
                Some(custom.to_path_buf()),
                "IOQ3_HOMEPATH override must win on {os}"
            );
        }

        // Empty override falls through to OS-specific defaults.
        assert_eq!(
            default_q3_homepath_for_os("linux", Some(Path::new("")), Some(home), None, None),
            Some(home.join(".q3a")),
            "Linux must default to $HOME/.q3a"
        );
        assert_eq!(
            default_q3_homepath_for_os("freebsd", None, Some(home), None, None),
            Some(home.join(".q3a")),
            "other Unix targets must default to $HOME/.q3a"
        );
        assert_eq!(
            default_q3_homepath_for_os("macos", None, Some(mac_home), None, None),
            Some(
                mac_home
                    .join("Library")
                    .join("Application Support")
                    .join("Quake3")
            ),
            "macOS must default to $HOME/Library/Application Support/Quake3"
        );
        assert_eq!(
            default_q3_homepath_for_os("windows", None, None, Some(appdata), Some(profile)),
            Some(appdata.join("Quake3")),
            "Windows must prefer %APPDATA%/Quake3 when APPDATA is set"
        );
        assert_eq!(
            default_q3_homepath_for_os("windows", None, None, Some(Path::new("")), Some(profile),),
            Some(profile.join("AppData").join("Roaming").join("Quake3")),
            "Windows must fall back to %USERPROFILE%/AppData/Roaming/Quake3 when APPDATA is unset/empty"
        );
        assert_eq!(
            default_q3_homepath_for_os("windows", None, Some(home), None, None),
            None,
            "Windows without APPDATA or USERPROFILE must return None"
        );
        assert_eq!(
            default_q3_homepath_for_os("macos", None, None, Some(appdata), Some(profile)),
            None,
            "macOS without HOME must return None"
        );
        assert_eq!(
            default_q3_homepath_for_os("android", None, Some(home), None, None),
            Some(home.join("ioquake3-rs")),
            "Android must default to $HOME/ioquake3-rs"
        );
        assert_eq!(
            default_q3_homepath_for_os("linux", None, None, Some(appdata), Some(profile)),
            None,
            "Linux without HOME must return None"
        );
    }

    fn build_fs_game_overlay_fixture(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "ioq3_fs_game_overlay_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = fs::remove_dir_all(&root);
        let base_dir = root.join("baseq3");
        let mod_dir = root.join("cpma");
        fs::create_dir_all(base_dir.join("textures")).expect("create baseq3/textures");
        fs::create_dir_all(mod_dir.join("textures")).expect("create cpma/textures");
        fs::create_dir_all(mod_dir.join("scripts")).expect("create cpma/scripts");

        let base_pak = super::test_zip::make_stored_zip(&[
            ("textures/shared.tga", b"BASE_PK3_SHARED"),
            ("textures/base_only.tga", b"BASE_ONLY"),
            ("textures/loose_override.tga", b"BASE_PK3_LOOSE"),
            ("textures/mod_pk3_vs_base_loose.tga", b"BASE_PK3"),
            (
                "scripts/common.shader",
                b"textures/shared\n{\n\t{\n\t\tmap textures/base.tga\n\t}\n}\n",
            ),
            ("vm/ui.qvm", b"BASE_UI_QVM"),
        ]);
        fs::write(base_dir.join("pak0.pk3"), &base_pak).expect("write base pak0");
        fs::write(
            base_dir.join("textures").join("mod_pk3_vs_base_loose.tga"),
            b"BASE_LOOSE",
        )
        .expect("write base loose");

        let mod_pak = super::test_zip::make_stored_zip(&[
            ("textures/shared.tga", b"MOD_PK3_SHARED"),
            ("textures/loose_override.tga", b"MOD_PK3_LOOSE"),
            ("textures/mod_pk3_vs_base_loose.tga", b"MOD_PK3_WINS"),
            ("textures/mod_only.tga", b"MOD_ONLY"),
            ("vm/ui.qvm", b"MOD_UI_QVM"),
        ]);
        fs::write(mod_dir.join("z-cpma.pk3"), &mod_pak).expect("write mod pk3");
        fs::write(
            mod_dir.join("textures").join("loose_override.tga"),
            b"MOD_LOOSE_WINS",
        )
        .expect("write mod loose");
        fs::write(
            mod_dir.join("scripts").join("cpma_loose.shader"),
            b"textures/shared\n{\n\t{\n\t\tmap textures/mod_loose.tga\n\t}\n}\n",
        )
        .expect("write mod loose shader");

        (root, base_dir, mod_dir)
    }

    #[test]
    fn fs_game_overlay_prioritizes_mod_loose_and_pk3_over_baseq3() {
        let (root, base_dir, mod_dir) = build_fs_game_overlay_fixture("precedence");

        let vanilla = PakSet::open_with_fs_game(&base_dir, Some("baseq3")).expect("open vanilla");
        assert_eq!(vanilla.fs_game(), "");
        assert_eq!(vanilla.root_dir(), Some(root.as_path()));
        assert_eq!(
            vanilla.read_file("textures/shared.tga").expect("read base"),
            Some(b"BASE_PK3_SHARED".to_vec())
        );

        let modded = PakSet::open_with_fs_game(&base_dir, Some("cpma")).expect("open cpma");
        assert_eq!(modded.fs_game(), "cpma");
        assert_eq!(modded.root_dir(), Some(root.as_path()));
        assert_eq!(modded.mod_dir(), Some(mod_dir.as_path()));

        // Precedence: mod loose > mod pk3 > baseq3 loose > baseq3 pk3.
        assert_eq!(
            modded
                .read_file("textures/loose_override.tga")
                .expect("mod loose"),
            Some(b"MOD_LOOSE_WINS".to_vec())
        );
        assert_eq!(
            modded
                .read_file_with_loose("textures/mod_pk3_vs_base_loose.tga")
                .expect("mod pk3 vs base loose"),
            Some(b"MOD_PK3_WINS".to_vec())
        );
        assert_eq!(
            modded.read_file("textures/shared.tga").expect("mod pk3"),
            Some(b"MOD_PK3_SHARED".to_vec())
        );
        assert_eq!(
            modded
                .read_file("textures/base_only.tga")
                .expect("base fallback"),
            Some(b"BASE_ONLY".to_vec())
        );
        assert_eq!(
            modded.read_file("textures/mod_only.tga").expect("mod only"),
            Some(b"MOD_ONLY".to_vec())
        );
        assert_eq!(
            modded.read_file("vm/ui.qvm").expect("mod qvm"),
            Some(b"MOD_UI_QVM".to_vec())
        );
        assert_eq!(
            modded.read_base_file("vm/ui.qvm").expect("base qvm"),
            Some(b"BASE_UI_QVM".to_vec())
        );
        assert!(modded.contains_file("textures/loose_override.tga"));
        let scripts = modded.file_list("scripts", ".shader");
        assert!(scripts.iter().any(|s| s == "common.shader"));
        assert!(scripts.iter().any(|s| s == "cpma_loose.shader"));
        let shaders = modded.shader_info().expect("parse shaders");
        assert_eq!(
            shaders
                .get("textures/shared")
                .and_then(|s| s.map_image.as_deref()),
            Some("textures/mod_loose.tga")
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn fs_game_rejects_invalid_and_missing_mod_names() {
        let (root, base_dir, _) = build_fs_game_overlay_fixture("invalid");
        for bad in [
            "..",
            ".",
            "../escape",
            "a/b",
            "a\\b",
            ".hidden",
            "missing_mod",
        ] {
            assert!(
                PakSet::open_with_fs_game(&base_dir, Some(bad)).is_err(),
                "fs_game '{bad}' must be rejected"
            );
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn discover_mods_lists_sibling_pk3_and_pk3dir_mods_with_descriptions() {
        let root = std::env::temp_dir().join(format!(
            "ioq3_discover_mods_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = fs::remove_dir_all(&root);
        let base_dir = root.join("baseq3");
        let missionpack = root.join("missionpack");
        let cpma = root.join("cpma");
        let defrag = root.join("defrag");
        let docs = root.join("docs");
        let hidden = root.join(".hidden_mod");

        for dir in [&base_dir, &missionpack, &cpma, &defrag, &docs, &hidden] {
            fs::create_dir_all(dir).expect("create dir");
        }
        let empty_pak = super::test_zip::make_stored_zip(&[("readme.txt", b"ok")]);
        fs::write(base_dir.join("pak0.pk3"), &empty_pak).expect("write base pak0");
        fs::write(missionpack.join("pak0.pk3"), &empty_pak).expect("write missionpack pak0");
        fs::write(
            missionpack.join("description.txt"),
            b"Quake III: Team Arena\r\n",
        )
        .expect("write missionpack description");
        fs::write(cpma.join("z-cpma.pk3"), &empty_pak).expect("write cpma pk3");
        fs::create_dir_all(defrag.join("maps.pk3dir")).expect("create defrag pk3dir");
        fs::write(
            defrag.join("description.txt"),
            b"DeFRaG Trickjumping\nExtra line ignored\n",
        )
        .expect("write defrag description");
        fs::write(docs.join("manual.txt"), b"not a mod").expect("write docs");
        fs::write(hidden.join("pak0.pk3"), &empty_pak).expect("write hidden pak0");

        let paks = PakSet::open(&base_dir).expect("open baseq3");
        let mods = paks.discover_mods();
        assert_eq!(
            mods,
            vec![
                ("cpma".to_owned(), "cpma".to_owned()),
                ("defrag".to_owned(), "DeFRaG Trickjumping".to_owned()),
                ("missionpack".to_owned(), "Quake III: Team Arena".to_owned(),),
            ],
            "discover_mods must exclude baseq3, hidden dirs, and non-mod dirs"
        );

        let _ = fs::remove_dir_all(&root);
    }
}
