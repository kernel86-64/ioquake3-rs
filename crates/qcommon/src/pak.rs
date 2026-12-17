//! Minimal PK3 (ZIP) asset reader for Quake III `.pk3` files.
//!
//! This is a thin-client shortcut; the full `qcommon/files.c` port will later
//! replace it while keeping the same lookup behavior.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use flate2::read::DeflateDecoder;

/// Default local Quake III asset directory.
pub const DEFAULT_BASEDIR: &str = "/mnt/TOSHIBA2TB/Games/q3a/baseq3";

/// Asset loading error.
#[derive(Debug)]
pub struct AssetError(String);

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

/// Minimal shader-script info needed by the thin renderer.
#[derive(Clone, Debug, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "mirrors independent shader script surface flags and blend mode"
)]
pub struct ShaderInfo {
    pub editor_image: Option<String>,
    pub map_image: Option<String>,
    pub map_image2: Option<String>,
    pub nodraw: bool,
    pub sky: bool,
    pub transparent: bool,
    pub blend_add: bool,
}

#[derive(Clone, Debug)]
struct ZipEntry {
    method: u16,
    compressed: usize,
    uncompressed: usize,
    local_header: usize,
}

#[derive(Debug)]
struct PakArchive {
    name: String,
    data: Vec<u8>,
    entries: HashMap<String, ZipEntry>,
    entries_lower: HashMap<String, String>,
}

impl PakArchive {
    fn open(path: &Path) -> Result<Self, AssetError> {
        let data =
            fs::read(path).map_err(|e| AssetError(format!("read {}: {e}", path.display())))?;
        let name = match path.file_name() {
            Some(n) => n.to_string_lossy().into_owned(),
            None => path.display().to_string(),
        };
        if data.len() < 22 {
            return err(format!("{name}: file too small for ZIP"));
        }
        let search_start = data.len().saturating_sub(65_557);
        let mut eocd = None;
        for pos in (search_start..=data.len() - 22).rev() {
            if data.get(pos..pos + 4) == Some(&[0x50, 0x4b, 0x05, 0x06]) {
                eocd = Some(pos);
                break;
            }
        }
        let eocd = eocd.ok_or_else(|| AssetError(format!("{name}: no ZIP EOCD")))?;
        let count = usize::from(u16_at(&data, eocd + 10).unwrap_or(0));
        let cd_offset = usize_at(&data, eocd + 16)
            .ok_or_else(|| AssetError(format!("{name}: bad central directory offset")))?;
        let mut entries = HashMap::new();
        let mut entries_lower = HashMap::new();
        let mut off = cd_offset;
        for _ in 0..count {
            if u32_at(&data, off) != Some(0x0201_4b50) {
                return err(format!("{name}: bad central directory signature"));
            }
            let method = u16_at(&data, off + 10).unwrap_or(0);
            let compressed = usize_at(&data, off + 20).unwrap_or(0);
            let uncompressed = usize_at(&data, off + 24).unwrap_or(0);
            let name_len = usize::from(u16_at(&data, off + 28).unwrap_or(0));
            let extra_len = usize::from(u16_at(&data, off + 30).unwrap_or(0));
            let comment_len = usize::from(u16_at(&data, off + 32).unwrap_or(0));
            let local_header = usize_at(&data, off + 42).unwrap_or(0);
            let name_start = off + 46;
            let name_end = name_start
                .checked_add(name_len)
                .ok_or_else(|| AssetError(format!("{name}: name overflow")))?;
            let raw_name = data
                .get(name_start..name_end)
                .ok_or_else(|| AssetError(format!("{name}: truncated central directory")))?;
            let entry_name = String::from_utf8_lossy(raw_name).into_owned();
            entries_lower.insert(entry_name.to_ascii_lowercase(), entry_name.clone());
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
            data,
            entries,
            entries_lower,
        })
    }

    fn read(&self, entry_name: &str) -> Result<Option<Vec<u8>>, AssetError> {
        let Some(actual) = self.entries_lower.get(&entry_name.to_ascii_lowercase()) else {
            return Ok(None);
        };
        let entry_name = actual.as_str();
        let Some(entry) = self.entries.get(entry_name) else {
            return Ok(None);
        };
        let local = entry.local_header;
        if u32_at(&self.data, local) != Some(0x0403_4b50) {
            return err(format!("{}: bad local header for {entry_name}", self.name));
        }
        let name_len = usize::from(u16_at(&self.data, local + 26).unwrap_or(0));
        let extra_len = usize::from(u16_at(&self.data, local + 28).unwrap_or(0));
        let start = local
            .checked_add(30)
            .and_then(|v| v.checked_add(name_len))
            .and_then(|v| v.checked_add(extra_len))
            .ok_or_else(|| AssetError(format!("{}: local header overflow", self.name)))?;
        let end = start
            .checked_add(entry.compressed)
            .ok_or_else(|| AssetError(format!("{}: compressed size overflow", self.name)))?;
        let raw = self
            .data
            .get(start..end)
            .ok_or_else(|| AssetError(format!("{}: truncated entry {entry_name}", self.name)))?;
        match entry.method {
            0 => Ok(Some(raw.to_vec())),
            8 => {
                let mut decoder = DeflateDecoder::new(raw);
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

/// Collection of `.pk3` archives in a base directory.
#[derive(Debug)]
pub struct PakSet {
    archives: Vec<PakArchive>,
}

impl PakSet {
    /// Open all `*.pk3` files in `basedir` in filename order.
    ///
    /// # Errors
    ///
    /// Returns an error on I/O or ZIP parsing errors.
    pub fn open(basedir: &Path) -> Result<Self, AssetError> {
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
        if archives.is_empty() {
            return err(format!("no .pk3 files found in {}", basedir.display()));
        }
        Ok(Self { archives })
    }

    /// Read one file from the highest-priority (latest) archive containing it.
    ///
    /// Later `.pk3` files override earlier ones, matching Quake search-path order.
    ///
    /// # Errors
    ///
    /// Returns an error on I/O or decompression errors.
    pub fn read_file(&self, entry_name: &str) -> Result<Option<Vec<u8>>, AssetError> {
        for archive in self.archives.iter().rev() {
            if let Some(bytes) = archive.read(entry_name)? {
                return Ok(Some(bytes));
            }
        }
        Ok(None)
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
}

#[expect(
    clippy::too_many_lines,
    reason = "linear shader script parser kept together for parity review"
)]
fn parse_shader_scripts(bytes: &[u8], out: &mut HashMap<String, ShaderInfo>) {
    let text = String::from_utf8_lossy(bytes);
    let mut current = String::new();
    let mut info = ShaderInfo::default();
    let mut depth = 0_usize;
    for raw_line in text.lines() {
        let line = raw_line.split("//").next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if depth == 0 {
            if line == "{" {
                depth = 1;
            } else if let Some(header) = line.strip_suffix('{') {
                current = header.trim().to_string();
                info = ShaderInfo::default();
                depth = 1;
            } else {
                current = line.to_string();
                info = ShaderInfo::default();
            }
            continue;
        }
        let opens = line.matches('{').count();
        let closes = line.matches('}').count();
        if opens == 0 && closes == 0 {
            let mut parts = line.split_whitespace();
            match parts.next() {
                Some("qer_editorimage") if depth == 1 => {
                    if let Some(path) = parts.next() {
                        info.editor_image = Some(path.trim_matches('"').to_string());
                    }
                }
                Some("surfaceparm") if depth == 1 => {
                    // Fog volumes are not rendered as opaque geometry until the
                    // volumetric fog pass exists; skipping avoids checker walls.
                    match parts.next() {
                        Some("nodraw" | "fog") => info.nodraw = true,
                        Some("sky") => info.sky = true,
                        Some("trans") => info.transparent = true,
                        _ => {}
                    }
                }
                Some("map") => {
                    if let Some(target) = parts.next()
                        && !target.starts_with('$')
                        && !target.starts_with('*')
                    {
                        let target = target.trim_matches('"').to_string();
                        if info.map_image.is_none() {
                            info.map_image = Some(target);
                        } else if info.map_image2.is_none()
                            && info.map_image.as_deref() != Some(target.as_str())
                        {
                            info.map_image2 = Some(target);
                        }
                    }
                }
                Some("animMap") => {
                    let _freq = parts.next();
                    if let Some(target) = parts.next()
                        && !target.starts_with('$')
                        && !target.starts_with('*')
                    {
                        let target = target.trim_matches('"').to_string();
                        if info.map_image.is_none() {
                            info.map_image = Some(target);
                        } else if info.map_image2.is_none()
                            && info.map_image.as_deref() != Some(target.as_str())
                        {
                            info.map_image2 = Some(target);
                        }
                    }
                }
                Some("blendfunc") => {
                    let rest: Vec<&str> = parts.collect();
                    let joined = rest.join(" ").to_ascii_lowercase();
                    let ones = rest
                        .iter()
                        .filter(|token| {
                            token.eq_ignore_ascii_case("gl_one")
                                || token.eq_ignore_ascii_case("one")
                        })
                        .count();
                    if joined.contains("add") || ones >= 2 {
                        info.blend_add = true;
                        info.transparent = true;
                    } else if joined.contains("blend")
                        || joined.contains("src_alpha")
                        || joined.contains("one_minus_src_alpha")
                    {
                        info.transparent = true;
                    }
                }
                Some("alphafunc") => {
                    info.transparent = true;
                }
                _ => {}
            }
        }
        depth = depth.saturating_add(opens).saturating_sub(closes);
        if depth == 0 {
            if !current.is_empty() {
                out.insert(current.clone(), info.clone());
            }
            current.clear();
            info = ShaderInfo::default();
        }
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
}
