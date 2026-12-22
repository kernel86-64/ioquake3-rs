//! Quake III shader parser and registry (`tr_shader.c`, `tr_local.h`).

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use ioq3_qcommon::files::{FileSystem, is_ext};
use ioq3_qcommon::pak::{AssetError, PakSet};
use ioq3_qcommon::q_shared::Parser;

pub const MAX_SHADER_STAGES: usize = 8;
pub const MAX_IMAGE_ANIMATIONS: usize = 8;
pub const MAX_SHADER_DEFORMS: usize = 3;
pub const TR_MAX_TEXMODS: usize = 4;
pub const NUM_TEXTURE_BUNDLES: usize = 2;

pub const LIGHTMAP_2D: i32 = -4;
pub const LIGHTMAP_BY_VERTEX: i32 = -3;
pub const LIGHTMAP_WHITEIMAGE: i32 = -2;
pub const LIGHTMAP_NONE: i32 = -1;

// `GLS_*` stage state bits (`tr_local.h`).
pub const GLS_SRCBLEND_ZERO: u32 = 0x0000_0001;
pub const GLS_SRCBLEND_ONE: u32 = 0x0000_0002;
pub const GLS_SRCBLEND_DST_COLOR: u32 = 0x0000_0003;
pub const GLS_SRCBLEND_ONE_MINUS_DST_COLOR: u32 = 0x0000_0004;
pub const GLS_SRCBLEND_SRC_ALPHA: u32 = 0x0000_0005;
pub const GLS_SRCBLEND_ONE_MINUS_SRC_ALPHA: u32 = 0x0000_0006;
pub const GLS_SRCBLEND_DST_ALPHA: u32 = 0x0000_0007;
pub const GLS_SRCBLEND_ONE_MINUS_DST_ALPHA: u32 = 0x0000_0008;
pub const GLS_SRCBLEND_ALPHA_SATURATE: u32 = 0x0000_0009;
pub const GLS_SRCBLEND_BITS: u32 = 0x0000_000f;

pub const GLS_DSTBLEND_ZERO: u32 = 0x0000_0010;
pub const GLS_DSTBLEND_ONE: u32 = 0x0000_0020;
pub const GLS_DSTBLEND_SRC_COLOR: u32 = 0x0000_0030;
pub const GLS_DSTBLEND_ONE_MINUS_SRC_COLOR: u32 = 0x0000_0040;
pub const GLS_DSTBLEND_SRC_ALPHA: u32 = 0x0000_0050;
pub const GLS_DSTBLEND_ONE_MINUS_SRC_ALPHA: u32 = 0x0000_0060;
pub const GLS_DSTBLEND_DST_ALPHA: u32 = 0x0000_0070;
pub const GLS_DSTBLEND_ONE_MINUS_DST_ALPHA: u32 = 0x0000_0080;
pub const GLS_DSTBLEND_BITS: u32 = 0x0000_00f0;

pub const GLS_DEPTHMASK_TRUE: u32 = 0x0000_0100;
pub const GLS_POLYMODE_LINE: u32 = 0x0000_1000;
pub const GLS_DEPTHTEST_DISABLE: u32 = 0x0001_0000;
pub const GLS_DEPTHFUNC_EQUAL: u32 = 0x0002_0000;

pub const GLS_ATEST_GT_0: u32 = 0x1000_0000;
pub const GLS_ATEST_LT_80: u32 = 0x2000_0000;
pub const GLS_ATEST_GE_80: u32 = 0x4000_0000;
pub const GLS_ATEST_BITS: u32 = 0x7000_0000;

pub const GLS_DEFAULT: u32 = GLS_DEPTHMASK_TRUE;

// Surface and content flags (`surfaceflags.h`) used by `surfaceParm`.
pub const CONTENTS_LAVA: u32 = 8;
pub const CONTENTS_SLIME: u32 = 16;
pub const CONTENTS_WATER: u32 = 32;
pub const CONTENTS_FOG: u32 = 64;
pub const CONTENTS_AREAPORTAL: u32 = 0x8000;
pub const CONTENTS_PLAYERCLIP: u32 = 0x1_0000;
pub const CONTENTS_MONSTERCLIP: u32 = 0x2_0000;
pub const CONTENTS_CLUSTERPORTAL: u32 = 0x10_0000;
pub const CONTENTS_DONOTENTER: u32 = 0x20_0000;
pub const CONTENTS_ORIGIN: u32 = 0x100_0000;
pub const CONTENTS_DETAIL: u32 = 0x800_0000;
pub const CONTENTS_STRUCTURAL: u32 = 0x1000_0000;
pub const CONTENTS_TRANSLUCENT: u32 = 0x2000_0000;
pub const CONTENTS_NODROP: u32 = 0x8000_0000;

pub const SURF_NODAMAGE: u32 = 0x1;
pub const SURF_SLICK: u32 = 0x2;
pub const SURF_SKY: u32 = 0x4;
pub const SURF_LADDER: u32 = 0x8;
pub const SURF_NOIMPACT: u32 = 0x10;
pub const SURF_NOMARKS: u32 = 0x20;
pub const SURF_FLESH: u32 = 0x40;
pub const SURF_NODRAW: u32 = 0x80;
pub const SURF_HINT: u32 = 0x100;
pub const SURF_NOLIGHTMAP: u32 = 0x400;
pub const SURF_POINTLIGHT: u32 = 0x800;
pub const SURF_METALSTEPS: u32 = 0x1000;
pub const SURF_NOSTEPS: u32 = 0x2000;
pub const SURF_NONSOLID: u32 = 0x4000;
pub const SURF_LIGHTFILTER: u32 = 0x8000;
pub const SURF_ALPHASHADOW: u32 = 0x1_0000;
pub const SURF_NODLIGHT: u32 = 0x2_0000;
pub const SURF_DUST: u32 = 0x4_0000;

/// Error returned when loading shader scripts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShaderError(String);

impl fmt::Display for ShaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ShaderError {}

impl From<AssetError> for ShaderError {
    fn from(err: AssetError) -> Self {
        Self(err.to_string())
    }
}

/// Mipmap / edge-clamp policy passed to [`ShaderRegistry::find_shader`].
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum MipMode {
    #[default]
    MipMap,
    NoMipClamp,
}

/// Shader sort key (`shaderSort_t`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[repr(u8)]
pub enum ShaderSort {
    #[default]
    Bad = 0,
    Portal = 1,
    Environment = 2,
    Opaque = 3,
    Decal = 4,
    SeeThrough = 5,
    Banner = 6,
    Fog = 7,
    Underwater = 8,
    Blend0 = 9,
    Blend1 = 10,
    Blend2 = 11,
    Blend3 = 12,
    Blend6 = 13,
    StencilShadow = 14,
    AlmostNearest = 15,
    Nearest = 16,
}

impl ShaderSort {
    #[must_use]
    pub const fn as_f32(self) -> f32 {
        match self {
            Self::Bad => 0.0,
            Self::Portal => 1.0,
            Self::Environment => 2.0,
            Self::Opaque => 3.0,
            Self::Decal => 4.0,
            Self::SeeThrough => 5.0,
            Self::Banner => 6.0,
            Self::Fog => 7.0,
            Self::Underwater => 8.0,
            Self::Blend0 => 9.0,
            Self::Blend1 => 10.0,
            Self::Blend2 => 11.0,
            Self::Blend3 => 12.0,
            Self::Blend6 => 13.0,
            Self::StencilShadow => 14.0,
            Self::AlmostNearest => 15.0,
            Self::Nearest => 16.0,
        }
    }
}

/// Periodic waveform function (`genFunc_t`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum GenFunc {
    #[default]
    None,
    Sin,
    Square,
    Triangle,
    Sawtooth,
    InverseSawtooth,
    Noise,
}

/// Periodic waveform parameters (`waveForm_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WaveForm {
    pub func: GenFunc,
    pub base: f32,
    pub amplitude: f32,
    pub phase: f32,
    pub frequency: f32,
}

/// Texture coordinate generation mode (`texCoordGen_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum TcGen {
    #[default]
    Bad,
    Identity,
    Lightmap,
    Texture,
    EnvironmentMapped,
    Fog,
    Vector([[f32; 3]; 2]),
}

/// Texture coordinate modifier (`texModInfo_t`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TcModInfo {
    Turb(WaveForm),
    Scale([f32; 2]),
    Scroll([f32; 2]),
    Stretch(WaveForm),
    Transform {
        matrix: [[f32; 2]; 2],
        translate: [f32; 2],
    },
    EntityTranslate,
    Rotate(f32),
}

/// Vertex RGB color generation mode (`colorGen_t`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum RgbGen {
    #[default]
    Bad,
    IdentityLighting,
    Identity,
    Entity,
    OneMinusEntity,
    ExactVertex,
    Vertex,
    OneMinusVertex,
    Waveform,
    LightingDiffuse,
    Fog,
    Const,
}

/// Vertex alpha generation mode (`alphaGen_t`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum AlphaGen {
    #[default]
    Identity,
    Skip,
    Entity,
    OneMinusEntity,
    Vertex,
    OneMinusVertex,
    LightingSpecular,
    Waveform,
    Portal,
    Const,
}

/// Fog color adjustment mode (`acff_t`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum Acff {
    #[default]
    None,
    ModulateRgb,
    ModulateRgba,
    ModulateAlpha,
}

/// Vertex deformation stage (`deformStage_t`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DeformStage {
    Wave {
        spread: f32,
        wave: WaveForm,
    },
    Normals {
        amplitude: f32,
        frequency: f32,
    },
    Bulge {
        width: f32,
        height: f32,
        speed: f32,
    },
    Move {
        move_vector: [f32; 3],
        wave: WaveForm,
    },
    Autosprite,
    Autosprite2,
    ProjectionShadow,
    Text(usize),
}

/// Face culling mode (`cullType_t`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum CullType {
    #[default]
    FrontSided,
    BackSided,
    TwoSided,
}

/// Fog pass mode (`fogPass_t`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum FogPass {
    #[default]
    None,
    Equal,
    Le,
}

/// Skybox parameters (`skyParms_t`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SkyParms {
    pub cloud_height: f32,
    pub outerbox: [Option<String>; 6],
    pub innerbox: [Option<String>; 6],
}

/// Fog volume parameters (`fogParms_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FogParms {
    pub color: [f32; 3],
    pub depth_for_opaque: f32,
}

/// Texture bundle for a shader stage (`textureBundle_t`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextureBundle {
    pub image_names: Vec<String>,
    pub image_animation_speed: f32,
    pub tc_gen: TcGen,
    pub tc_mods: Vec<TcModInfo>,
    pub video_map_name: Option<String>,
    pub is_lightmap: bool,
    pub is_video_map: bool,
    pub is_clamp: bool,
}

impl TextureBundle {
    /// Number of animation frames (`animMap`), or `0` for static maps.
    #[must_use]
    pub fn num_image_animations(&self) -> usize {
        if self.image_animation_speed > 0.0 || self.image_names.len() > 1 {
            self.image_names.len()
        } else {
            0
        }
    }
}

/// Single rendering pass within a [`Shader`] (`shaderStage_t`).
#[derive(Clone, Debug, PartialEq)]
pub struct ShaderStage {
    pub active: bool,
    pub bundle: [TextureBundle; NUM_TEXTURE_BUNDLES],
    pub rgb_wave: WaveForm,
    pub rgb_gen: RgbGen,
    pub alpha_wave: WaveForm,
    pub alpha_gen: AlphaGen,
    pub constant_color: [u8; 4],
    pub state_bits: u32,
    pub adjust_colors_for_fog: Acff,
    pub is_detail: bool,
}

impl Default for ShaderStage {
    fn default() -> Self {
        Self {
            active: false,
            bundle: [TextureBundle::default(), TextureBundle::default()],
            rgb_wave: WaveForm::default(),
            rgb_gen: RgbGen::Bad,
            alpha_wave: WaveForm::default(),
            alpha_gen: AlphaGen::Identity,
            constant_color: [255, 255, 255, 255],
            state_bits: 0,
            adjust_colors_for_fog: Acff::None,
            is_detail: false,
        }
    }
}

/// Parsed Quake III shader (`shader_t`).
#[derive(Clone, Debug, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "mirrors C shader_t qboolean fields directly"
)]
pub struct Shader {
    pub name: String,
    pub lightmap_index: i32,
    pub index: usize,
    pub sorted_index: usize,
    pub sort: f32,
    pub default_shader: bool,
    pub explicitly_defined: bool,
    pub surface_flags: u32,
    pub content_flags: u32,
    pub entity_mergable: bool,
    pub is_sky: bool,
    pub sky: SkyParms,
    pub fog_parms: FogParms,
    pub portal_range: f32,
    pub cull_type: CullType,
    pub polygon_offset: bool,
    pub no_mip_maps: bool,
    pub no_pic_mip: bool,
    pub fog_pass: FogPass,
    pub needs_normal: bool,
    pub needs_st1: bool,
    pub needs_st2: bool,
    pub needs_color: bool,
    pub deforms: Vec<DeformStage>,
    pub stages: Vec<ShaderStage>,
    pub clamp_time: f64,
    pub time_offset: f64,
    pub remapped_shader: Option<usize>,
}

impl Shader {
    fn blank(name: String, lightmap_index: i32) -> Self {
        Self {
            name,
            lightmap_index,
            index: 0,
            sorted_index: 0,
            sort: 0.0,
            default_shader: false,
            explicitly_defined: false,
            surface_flags: 0,
            content_flags: 0,
            entity_mergable: false,
            is_sky: false,
            sky: SkyParms::default(),
            fog_parms: FogParms::default(),
            portal_range: 0.0,
            cull_type: CullType::FrontSided,
            polygon_offset: false,
            no_mip_maps: false,
            no_pic_mip: false,
            fog_pass: FogPass::None,
            needs_normal: false,
            needs_st1: false,
            needs_st2: false,
            needs_color: false,
            deforms: Vec::new(),
            stages: Vec::new(),
            clamp_time: 0.0,
            time_offset: 0.0,
            remapped_shader: None,
        }
    }
}

/// Registry of parsed and implicit Quake III shaders (`tr_shader.c`).
#[derive(Clone, Debug)]
pub struct ShaderRegistry {
    shaders: Vec<Arc<Shader>>,
    sorted_indices: Vec<usize>,
    by_name: HashMap<String, Vec<usize>>,
    shader_texts: HashMap<String, String>,
}

impl Default for ShaderRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ShaderRegistry {
    /// Initialize an empty registry with `<default>` (index 0) and `<stencil shadow>` (index 1).
    #[must_use]
    pub fn new() -> Self {
        let mut registry = Self {
            shaders: Vec::new(),
            sorted_indices: Vec::new(),
            by_name: HashMap::new(),
            shader_texts: HashMap::new(),
        };
        registry.create_internal_shaders();
        registry
    }

    /// Load and index all `scripts/*.shader` files from a [`PakSet`].
    ///
    /// # Errors
    ///
    /// Returns [`ShaderError`] if reading a `.shader` entry from the archive fails.
    pub fn from_pak_set(paks: &PakSet) -> Result<Self, ShaderError> {
        let mut registry = Self::new();
        registry.reload_shader_texts_from_pak_set(paks)?;
        Ok(registry)
    }

    /// Re-index `scripts/*.shader` definitions from an updated [`PakSet`] without
    /// invalidating previously registered [`crate::QHandle`] shader indices.
    ///
    /// # Errors
    ///
    /// Returns [`ShaderError`] if reading a `.shader` entry from the archive fails.
    pub fn reload_shader_texts_from_pak_set(&mut self, paks: &PakSet) -> Result<(), ShaderError> {
        self.shader_texts.clear();
        let files = paks.file_list("scripts", ".shader");
        // Match C `ScanAndLoadShaderFiles`: later files in the sorted list
        // are placed earlier in `s_shaderText`, taking precedence on collisions.
        for file in files.iter().rev() {
            let path = format!("scripts/{file}");
            if let Some(bytes) = paks.read_file(&path)? {
                let text = String::from_utf8_lossy(&bytes);
                self.load_shader_text(&path, &text);
            }
        }
        Ok(())
    }

    /// Load and index all `scripts/*.shader` files from a [`FileSystem`].
    ///
    /// # Errors
    ///
    /// Returns [`ShaderError`] if reading a `.shader` file fails.
    pub fn from_filesystem(fs: &FileSystem) -> Result<Self, ShaderError> {
        let mut registry = Self::new();
        let files = fs.get_file_list("scripts", ".shader");
        for file_bytes in files.iter().rev() {
            let file = String::from_utf8_lossy(file_bytes);
            let path = format!("scripts/{file}");
            if let Some(bytes) = fs.read_file(&path)? {
                let text = String::from_utf8_lossy(&bytes);
                registry.load_shader_text(&path, &text);
            }
        }
        Ok(registry)
    }

    /// Validate and index all shader definitions from a single `.shader` script.
    ///
    /// Mirrors `ScanAndLoadShaderFiles`: if any shader block in `text` has a
    /// missing opening or closing brace, the entire script is ignored so one
    /// malformed file cannot corrupt other shaders.
    pub fn load_shader_text(&mut self, filename: &str, text: &str) {
        let bytes = text.as_bytes();
        let mut parser = Parser::new();
        parser.begin_parse_session(filename.as_bytes());
        let mut cursor = Some(bytes);

        let mut definitions: Vec<(String, String)> = Vec::new();
        while let Some(name) = next_token_str(&mut parser, &mut cursor, LineBreaks::Allow) {
            let Some(brace) = next_token_str(&mut parser, &mut cursor, LineBreaks::Allow) else {
                return;
            };
            if brace != "{" {
                return;
            }
            let Some(body_start) = cursor else {
                return;
            };
            if !parser.skip_braced_section(&mut cursor, 1) {
                return;
            }
            let remaining_len = cursor.map_or(0, <[u8]>::len);
            let consumed = body_start.len().saturating_sub(remaining_len);
            let body = String::from_utf8_lossy(&body_start[..consumed]);
            definitions.push((name.to_ascii_lowercase(), format!("{{\n{body}")));
        }

        for (key, block) in definitions {
            self.shader_texts.entry(key).or_insert(block);
        }
    }

    /// Number of unique shader definitions indexed from `.shader` scripts.
    #[must_use]
    pub fn shader_text_count(&self) -> usize {
        self.shader_texts.len()
    }

    /// Number of instantiated shaders in the registry (including internal ones).
    #[must_use]
    pub fn shader_count(&self) -> usize {
        self.shaders.len()
    }

    /// Slice of all instantiated shaders.
    #[must_use]
    pub fn shaders(&self) -> &[Arc<Shader>] {
        &self.shaders
    }

    /// Retrieve a shader by handle index, falling back to `<default>` (index 0).
    #[must_use]
    pub fn get(&self, index: usize) -> &Shader {
        self.shaders
            .get(index)
            .map_or(&self.shaders[0], Arc::as_ref)
    }

    /// Retrieve a shader handle as a cheaply cloned [`Arc<Shader>`], following any active
    /// [`Shader::remapped_shader`].
    #[must_use]
    pub fn resolve_arc(&self, index: usize) -> Arc<Shader> {
        let sh = self.shaders.get(index).unwrap_or(&self.shaders[0]);
        if let Some(remapped) = sh.remapped_shader {
            Arc::clone(self.shaders.get(remapped).unwrap_or(&self.shaders[0]))
        } else {
            Arc::clone(sh)
        }
    }

    /// Retrieve a shader by handle index, following any active [`Shader::remapped_shader`].
    #[must_use]
    pub fn resolve(&self, index: usize) -> &Shader {
        let sh = self.get(index);
        if let Some(remapped) = sh.remapped_shader {
            self.get(remapped)
        } else {
            sh
        }
    }

    /// Find an already-loaded shader by name (`R_FindShaderByName`), or `0` (`<default>`).
    #[must_use]
    pub fn find_shader_by_name(&self, name: &str) -> usize {
        if name.is_empty() {
            return 0;
        }
        let stripped = strip_extension(name).to_ascii_lowercase();
        if let Some(indices) = self.by_name.get(&stripped)
            && let Some(&first) = indices.first()
        {
            return first;
        }
        0
    }

    /// Find or instantiate a shader (`R_FindShader`).
    ///
    /// Checks loaded shaders first, then explicit `.shader` definitions, and
    /// otherwise creates a `<default>` placeholder. Use
    /// [`ShaderRegistry::find_shader_with_images`] or
    /// [`ShaderRegistry::register_shader_from_image`] when an image lookup
    /// callback is available for implicit image-backed shaders.
    pub fn find_shader(&mut self, name: &str, lightmap_index: i32, mip_mode: MipMode) -> usize {
        self.find_shader_with_images(name, lightmap_index, mip_mode, |_| false)
    }

    /// Find or instantiate a shader (`R_FindShader`) using `image_exists` to
    /// resolve implicit image-backed shaders when no explicit script exists.
    pub fn find_shader_with_images(
        &mut self,
        name: &str,
        lightmap_index: i32,
        mip_mode: MipMode,
        image_exists: impl Fn(&str) -> bool,
    ) -> usize {
        if name.is_empty() {
            return 0;
        }

        let lightmap_index = if lightmap_index < LIGHTMAP_2D {
            LIGHTMAP_BY_VERTEX
        } else {
            lightmap_index
        };

        let stripped = strip_extension(name);
        let key = stripped.to_ascii_lowercase();

        if let Some(indices) = self.by_name.get(&key) {
            for &idx in indices {
                let sh = &self.shaders[idx];
                if sh.lightmap_index == lightmap_index || sh.default_shader {
                    return idx;
                }
            }
        }

        let mut working = Shader::blank(stripped.to_owned(), lightmap_index);
        working.needs_normal = true;
        working.needs_st1 = true;
        working.needs_st2 = true;
        working.needs_color = true;
        if mip_mode == MipMode::NoMipClamp {
            working.no_mip_maps = true;
            working.no_pic_mip = true;
        }

        if let Some(script_text) = self.shader_texts.get(&key).cloned() {
            if !parse_shader(&mut working, &script_text) {
                working.default_shader = true;
            }
            return self.finish_shader(working);
        }

        if !image_exists(name) {
            working.default_shader = true;
            return self.finish_shader(working);
        }

        build_implicit_stages(&mut working, name, mip_mode);
        self.finish_shader(working)
    }

    /// Create an implicit shader backed directly by `image_name` (`RE_RegisterShaderFromImage`).
    pub fn register_shader_from_image(&mut self, name: &str, lightmap_index: i32) -> usize {
        let key = name.to_ascii_lowercase();
        if let Some(indices) = self.by_name.get(&key) {
            for &idx in indices {
                let sh = &self.shaders[idx];
                if sh.lightmap_index == lightmap_index || sh.default_shader {
                    return idx;
                }
            }
        }

        let mut working = Shader::blank(name.to_owned(), lightmap_index);
        working.needs_normal = true;
        working.needs_st1 = true;
        working.needs_st2 = true;
        working.needs_color = true;
        build_implicit_stages(&mut working, name, MipMode::MipMap);
        self.finish_shader(working)
    }

    /// Remap all loaded shaders matching `shader_name` to `new_shader_name` (`R_RemapShader`).
    pub fn remap_shader(
        &mut self,
        shader_name: &str,
        new_shader_name: &str,
        time_offset: Option<f64>,
    ) {
        let mut old_idx = self.find_shader_by_name(shader_name);
        if old_idx == 0 {
            old_idx = self.find_shader(shader_name, 0, MipMode::MipMap);
        }
        if old_idx == 0 || self.shaders[old_idx].default_shader {
            return;
        }

        let mut new_idx = self.find_shader_by_name(new_shader_name);
        if new_idx == 0 {
            new_idx = self.find_shader(new_shader_name, 0, MipMode::MipMap);
        }
        if new_idx == 0 || self.shaders[new_idx].default_shader {
            return;
        }

        let key = strip_extension(shader_name).to_ascii_lowercase();
        if let Some(indices) = self.by_name.get(&key) {
            for &idx in indices {
                let sh = Arc::make_mut(&mut self.shaders[idx]);
                if idx == new_idx {
                    sh.remapped_shader = None;
                } else {
                    sh.remapped_shader = Some(new_idx);
                }
            }
        }

        if let Some(offset) = time_offset {
            Arc::make_mut(&mut self.shaders[new_idx]).time_offset = offset;
        }
    }

    /// Parse every shader definition indexed in `shader_texts` and return any names that failed.
    pub fn parse_all_loaded_shaders(&mut self) -> Vec<String> {
        let names: Vec<String> = self.shader_texts.keys().cloned().collect();
        let mut failed = Vec::new();
        for name in names {
            let idx = self.find_shader(&name, LIGHTMAP_NONE, MipMode::MipMap);
            if self.get(idx).default_shader {
                failed.push(name);
            }
        }
        failed
    }

    fn create_internal_shaders(&mut self) {
        let mut default_sh = Shader::blank("<default>".to_owned(), LIGHTMAP_NONE);
        default_sh.default_shader = true;
        let mut stage = ShaderStage {
            active: true,
            state_bits: GLS_DEFAULT,
            ..ShaderStage::default()
        };
        stage.bundle[0].image_names.push("*default".to_owned());
        default_sh.stages.push(stage);
        self.finish_shader(default_sh);

        let mut shadow_sh = Shader::blank("<stencil shadow>".to_owned(), LIGHTMAP_NONE);
        shadow_sh.sort = ShaderSort::StencilShadow.as_f32();
        self.finish_shader(shadow_sh);
    }

    fn finish_shader(&mut self, mut working: Shader) -> usize {
        if working.is_sky {
            working.sort = ShaderSort::Environment.as_f32();
        }
        if working.polygon_offset && working.sort == 0.0 {
            working.sort = ShaderSort::Decal.as_f32();
        }

        let mut has_lightmap_stage = false;
        let mut kept_stages = Vec::with_capacity(working.stages.len());
        let first_blend_bits = working.stages.first().map_or(0, |s| {
            s.state_bits & (GLS_SRCBLEND_BITS | GLS_DSTBLEND_BITS)
        });

        for mut stage in working.stages.drain(..) {
            if !stage.active {
                break;
            }
            if stage.bundle[0].image_names.is_empty() {
                continue;
            }

            if stage.bundle[0].is_lightmap {
                if stage.bundle[0].tc_gen == TcGen::Bad {
                    stage.bundle[0].tc_gen = TcGen::Lightmap;
                }
                has_lightmap_stage = true;
            } else if stage.bundle[0].tc_gen == TcGen::Bad {
                stage.bundle[0].tc_gen = TcGen::Texture;
            }

            let stage_blend = stage.state_bits & (GLS_SRCBLEND_BITS | GLS_DSTBLEND_BITS);
            if stage_blend != 0 && first_blend_bits != 0 {
                let blend_src = stage.state_bits & GLS_SRCBLEND_BITS;
                let blend_dst = stage.state_bits & GLS_DSTBLEND_BITS;

                if (blend_src == GLS_SRCBLEND_ONE && blend_dst == GLS_DSTBLEND_ONE)
                    || (blend_src == GLS_SRCBLEND_ZERO
                        && blend_dst == GLS_DSTBLEND_ONE_MINUS_SRC_COLOR)
                {
                    stage.adjust_colors_for_fog = Acff::ModulateRgb;
                } else if blend_src == GLS_SRCBLEND_SRC_ALPHA
                    && blend_dst == GLS_DSTBLEND_ONE_MINUS_SRC_ALPHA
                {
                    stage.adjust_colors_for_fog = Acff::ModulateAlpha;
                } else if blend_src == GLS_SRCBLEND_ONE
                    && blend_dst == GLS_DSTBLEND_ONE_MINUS_SRC_ALPHA
                {
                    stage.adjust_colors_for_fog = Acff::ModulateRgba;
                }

                if working.sort == 0.0 {
                    if (stage.state_bits & GLS_DEPTHMASK_TRUE) != 0 {
                        working.sort = ShaderSort::SeeThrough.as_f32();
                    } else {
                        working.sort = ShaderSort::Blend0.as_f32();
                    }
                }
            }

            kept_stages.push(stage);
        }
        working.stages = kept_stages;

        if working.sort == 0.0 {
            working.sort = ShaderSort::Opaque.as_f32();
        }
        if working.lightmap_index >= 0 && !has_lightmap_stage {
            working.lightmap_index = LIGHTMAP_NONE;
        }
        if working.stages.is_empty()
            && !working.is_sky
            && (working.sort - ShaderSort::StencilShadow.as_f32()).abs() > f32::EPSILON
        {
            working.sort = ShaderSort::Fog.as_f32();
        }

        let idx = self.shaders.len();
        working.index = idx;
        let key = working.name.to_ascii_lowercase();
        self.by_name.entry(key).or_default().push(idx);
        self.shaders.push(Arc::new(working));
        self.insert_sorted(idx);
        idx
    }

    fn insert_sorted(&mut self, new_idx: usize) {
        let new_sort = self.shaders[new_idx].sort;
        let pos = self
            .sorted_indices
            .iter()
            .position(|&existing| self.shaders[existing].sort >= new_sort)
            .unwrap_or(self.sorted_indices.len());
        self.sorted_indices.insert(pos, new_idx);
        for (sorted_pos, &idx) in self.sorted_indices.iter().enumerate() {
            Arc::make_mut(&mut self.shaders[idx]).sorted_index = sorted_pos;
        }
    }
}

fn make_implicit_stage(
    image_name: &str,
    rgb_gen: RgbGen,
    alpha_gen: AlphaGen,
    state_bits: u32,
    mip_mode: MipMode,
) -> ShaderStage {
    let mut stage = ShaderStage {
        active: true,
        rgb_gen,
        alpha_gen,
        state_bits,
        ..ShaderStage::default()
    };
    stage.bundle[0].image_names.push(image_name.to_owned());
    stage.bundle[0].is_clamp = mip_mode == MipMode::NoMipClamp;
    stage
}

fn build_implicit_stages(shader: &mut Shader, image_name: &str, mip_mode: MipMode) {
    match shader.lightmap_index {
        LIGHTMAP_NONE => {
            shader.stages.push(make_implicit_stage(
                image_name,
                RgbGen::LightingDiffuse,
                AlphaGen::Identity,
                GLS_DEFAULT,
                mip_mode,
            ));
        }
        LIGHTMAP_BY_VERTEX => {
            shader.stages.push(make_implicit_stage(
                image_name,
                RgbGen::ExactVertex,
                AlphaGen::Skip,
                GLS_DEFAULT,
                mip_mode,
            ));
        }
        LIGHTMAP_2D => {
            shader.stages.push(make_implicit_stage(
                image_name,
                RgbGen::Vertex,
                AlphaGen::Vertex,
                GLS_DEPTHTEST_DISABLE | GLS_SRCBLEND_SRC_ALPHA | GLS_DSTBLEND_ONE_MINUS_SRC_ALPHA,
                mip_mode,
            ));
        }
        LIGHTMAP_WHITEIMAGE => {
            shader.stages.push(make_implicit_stage(
                "$whiteimage",
                RgbGen::IdentityLighting,
                AlphaGen::Identity,
                GLS_DEFAULT,
                MipMode::MipMap,
            ));
            shader.stages.push(make_implicit_stage(
                image_name,
                RgbGen::Identity,
                AlphaGen::Identity,
                GLS_SRCBLEND_DST_COLOR | GLS_DSTBLEND_ZERO,
                mip_mode,
            ));
        }
        _ => {
            let mut s0 = make_implicit_stage(
                "$lightmap",
                RgbGen::Identity,
                AlphaGen::Identity,
                GLS_DEFAULT,
                MipMode::MipMap,
            );
            s0.bundle[0].is_lightmap = true;
            shader.stages.push(s0);
            shader.stages.push(make_implicit_stage(
                image_name,
                RgbGen::Identity,
                AlphaGen::Identity,
                GLS_SRCBLEND_DST_COLOR | GLS_DSTBLEND_ZERO,
                mip_mode,
            ));
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum LineBreaks {
    Allow,
    SameLine,
}

fn next_token_str(
    parser: &mut Parser,
    cursor: &mut Option<&[u8]>,
    line_breaks: LineBreaks,
) -> Option<String> {
    let allow = line_breaks == LineBreaks::Allow;
    let tok = parser.parse_ext(cursor, allow);
    if tok.is_empty() {
        None
    } else {
        Some(String::from_utf8_lossy(&tok).into_owned())
    }
}

fn skip_rest_of_line(parser: &mut Parser, cursor: &mut Option<&[u8]>) {
    if let Some(mut slice) = *cursor {
        parser.skip_rest_of_line(&mut slice);
        *cursor = if slice.is_empty() { None } else { Some(slice) };
    }
}

fn parse_f32(token: &str) -> f32 {
    let mut end = 0_usize;
    for (idx, ch) in token.trim_start().char_indices() {
        let valid = ch.is_ascii_digit() || matches!(ch, '+' | '-' | '.' | 'e' | 'E');
        if !valid {
            break;
        }
        end = idx + ch.len_utf8();
    }
    if end == 0 {
        return 0.0;
    }
    token[..end].trim_start().parse::<f32>().unwrap_or(0.0)
}

fn parse_f64(token: &str) -> f64 {
    token.trim().parse::<f64>().unwrap_or(0.0)
}

fn f32_to_u8_scaled(v: f32) -> u8 {
    let scaled = (v * 255.0).clamp(0.0, 255.0);
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "scaled is clamped to [0.0, 255.0] before truncation to u8"
    )]
    {
        scaled as u8
    }
}

fn strip_extension(name: &str) -> &str {
    let last_slash = name.rfind(['/', '\\']);
    let search_start = last_slash.map_or(0, |i| i + 1);
    if let Some(dot) = name[search_start..].rfind('.') {
        &name[..search_start + dot]
    } else {
        name
    }
}

fn parse_vector<const N: usize>(
    parser: &mut Parser,
    cursor: &mut Option<&[u8]>,
) -> Option<[f32; N]> {
    let open = next_token_str(parser, cursor, LineBreaks::SameLine)?;
    if open != "(" {
        return None;
    }
    let mut out = [0.0_f32; N];
    for slot in &mut out {
        let tok = next_token_str(parser, cursor, LineBreaks::SameLine)?;
        *slot = parse_f32(&tok);
    }
    let close = next_token_str(parser, cursor, LineBreaks::SameLine)?;
    if close != ")" {
        return None;
    }
    Some(out)
}

fn name_to_afunc(name: &str) -> u32 {
    if name.eq_ignore_ascii_case("GT0") {
        GLS_ATEST_GT_0
    } else if name.eq_ignore_ascii_case("LT128") {
        GLS_ATEST_LT_80
    } else if name.eq_ignore_ascii_case("GE128") {
        GLS_ATEST_GE_80
    } else {
        0
    }
}

fn name_to_src_blend(name: &str) -> u32 {
    if name.eq_ignore_ascii_case("GL_ONE") {
        GLS_SRCBLEND_ONE
    } else if name.eq_ignore_ascii_case("GL_ZERO") {
        GLS_SRCBLEND_ZERO
    } else if name.eq_ignore_ascii_case("GL_DST_COLOR") {
        GLS_SRCBLEND_DST_COLOR
    } else if name.eq_ignore_ascii_case("GL_ONE_MINUS_DST_COLOR") {
        GLS_SRCBLEND_ONE_MINUS_DST_COLOR
    } else if name.eq_ignore_ascii_case("GL_SRC_ALPHA") {
        GLS_SRCBLEND_SRC_ALPHA
    } else if name.eq_ignore_ascii_case("GL_ONE_MINUS_SRC_ALPHA") {
        GLS_SRCBLEND_ONE_MINUS_SRC_ALPHA
    } else if name.eq_ignore_ascii_case("GL_DST_ALPHA") {
        GLS_SRCBLEND_DST_ALPHA
    } else if name.eq_ignore_ascii_case("GL_ONE_MINUS_DST_ALPHA") {
        GLS_SRCBLEND_ONE_MINUS_DST_ALPHA
    } else if name.eq_ignore_ascii_case("GL_SRC_ALPHA_SATURATE") {
        GLS_SRCBLEND_ALPHA_SATURATE
    } else {
        GLS_SRCBLEND_ONE
    }
}

fn name_to_dst_blend(name: &str) -> u32 {
    if name.eq_ignore_ascii_case("GL_ONE") {
        GLS_DSTBLEND_ONE
    } else if name.eq_ignore_ascii_case("GL_ZERO") {
        GLS_DSTBLEND_ZERO
    } else if name.eq_ignore_ascii_case("GL_SRC_ALPHA") {
        GLS_DSTBLEND_SRC_ALPHA
    } else if name.eq_ignore_ascii_case("GL_ONE_MINUS_SRC_ALPHA") {
        GLS_DSTBLEND_ONE_MINUS_SRC_ALPHA
    } else if name.eq_ignore_ascii_case("GL_DST_ALPHA") {
        GLS_DSTBLEND_DST_ALPHA
    } else if name.eq_ignore_ascii_case("GL_ONE_MINUS_DST_ALPHA") {
        GLS_DSTBLEND_ONE_MINUS_DST_ALPHA
    } else if name.eq_ignore_ascii_case("GL_SRC_COLOR") {
        GLS_DSTBLEND_SRC_COLOR
    } else if name.eq_ignore_ascii_case("GL_ONE_MINUS_SRC_COLOR") {
        GLS_DSTBLEND_ONE_MINUS_SRC_COLOR
    } else {
        GLS_DSTBLEND_ONE
    }
}

fn name_to_gen_func(name: &str) -> GenFunc {
    if name.eq_ignore_ascii_case("sin") {
        GenFunc::Sin
    } else if name.eq_ignore_ascii_case("square") {
        GenFunc::Square
    } else if name.eq_ignore_ascii_case("triangle") {
        GenFunc::Triangle
    } else if name.eq_ignore_ascii_case("sawtooth") {
        GenFunc::Sawtooth
    } else if name.eq_ignore_ascii_case("inversesawtooth") {
        GenFunc::InverseSawtooth
    } else if name.eq_ignore_ascii_case("noise") {
        GenFunc::Noise
    } else {
        GenFunc::Sin
    }
}

fn parse_wave_form(parser: &mut Parser, cursor: &mut Option<&[u8]>) -> WaveForm {
    let mut wave = WaveForm::default();
    let Some(func_tok) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
        return wave;
    };
    wave.func = name_to_gen_func(&func_tok);
    let Some(base_tok) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
        return wave;
    };
    wave.base = parse_f32(&base_tok);
    let Some(amp_tok) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
        return wave;
    };
    wave.amplitude = parse_f32(&amp_tok);
    let Some(phase_tok) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
        return wave;
    };
    wave.phase = parse_f32(&phase_tok);
    let Some(freq_tok) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
        return wave;
    };
    wave.frequency = parse_f32(&freq_tok);
    wave
}

fn parse_tex_mod(parser: &mut Parser, cursor: &mut Option<&[u8]>, stage: &mut ShaderStage) {
    if stage.bundle[0].tc_mods.len() >= TR_MAX_TEXMODS {
        skip_rest_of_line(parser, cursor);
        return;
    }

    let Some(kind) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
        return;
    };

    let tc_mod = if kind.eq_ignore_ascii_case("turb") {
        let Some(base) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        let Some(amp) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        let Some(phase) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        let Some(freq) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        Some(TcModInfo::Turb(WaveForm {
            func: GenFunc::Sin,
            base: parse_f32(&base),
            amplitude: parse_f32(&amp),
            phase: parse_f32(&phase),
            frequency: parse_f32(&freq),
        }))
    } else if kind.eq_ignore_ascii_case("scale") {
        let Some(sx) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        let Some(sy) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        Some(TcModInfo::Scale([parse_f32(&sx), parse_f32(&sy)]))
    } else if kind.eq_ignore_ascii_case("scroll") {
        let Some(sx) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        let Some(sy) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        Some(TcModInfo::Scroll([parse_f32(&sx), parse_f32(&sy)]))
    } else if kind.eq_ignore_ascii_case("stretch") {
        Some(TcModInfo::Stretch(parse_wave_form(parser, cursor)))
    } else if kind.eq_ignore_ascii_case("transform") {
        let Some(m00) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        let Some(m01) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        let Some(m10) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        let Some(m11) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        let Some(t0) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        let Some(t1) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        Some(TcModInfo::Transform {
            matrix: [
                [parse_f32(&m00), parse_f32(&m01)],
                [parse_f32(&m10), parse_f32(&m11)],
            ],
            translate: [parse_f32(&t0), parse_f32(&t1)],
        })
    } else if kind.eq_ignore_ascii_case("rotate") {
        let Some(deg) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        Some(TcModInfo::Rotate(parse_f32(&deg)))
    } else if kind.eq_ignore_ascii_case("entityTranslate") {
        Some(TcModInfo::EntityTranslate)
    } else {
        None
    };

    skip_rest_of_line(parser, cursor);
    if let Some(m) = tc_mod {
        stage.bundle[0].tc_mods.push(m);
    }
}

fn parse_rgb_gen(stage: &mut ShaderStage, parser: &mut Parser, cursor: &mut Option<&[u8]>) {
    let Some(gen_tok) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
        return;
    };
    if gen_tok.eq_ignore_ascii_case("wave") {
        stage.rgb_wave = parse_wave_form(parser, cursor);
        stage.rgb_gen = RgbGen::Waveform;
    } else if gen_tok.eq_ignore_ascii_case("const") {
        let color = parse_vector::<3>(parser, cursor).unwrap_or([0.0; 3]);
        stage.constant_color[0] = f32_to_u8_scaled(color[0]);
        stage.constant_color[1] = f32_to_u8_scaled(color[1]);
        stage.constant_color[2] = f32_to_u8_scaled(color[2]);
        stage.rgb_gen = RgbGen::Const;
    } else if gen_tok.eq_ignore_ascii_case("identity") {
        stage.rgb_gen = RgbGen::Identity;
    } else if gen_tok.eq_ignore_ascii_case("identityLighting") {
        stage.rgb_gen = RgbGen::IdentityLighting;
    } else if gen_tok.eq_ignore_ascii_case("entity") {
        stage.rgb_gen = RgbGen::Entity;
    } else if gen_tok.eq_ignore_ascii_case("oneMinusEntity") {
        stage.rgb_gen = RgbGen::OneMinusEntity;
    } else if gen_tok.eq_ignore_ascii_case("vertex") {
        stage.rgb_gen = RgbGen::Vertex;
        if stage.alpha_gen == AlphaGen::Identity {
            stage.alpha_gen = AlphaGen::Vertex;
        }
    } else if gen_tok.eq_ignore_ascii_case("exactVertex") {
        stage.rgb_gen = RgbGen::ExactVertex;
    } else if gen_tok.eq_ignore_ascii_case("lightingDiffuse") {
        stage.rgb_gen = RgbGen::LightingDiffuse;
    } else if gen_tok.eq_ignore_ascii_case("oneMinusVertex") {
        stage.rgb_gen = RgbGen::OneMinusVertex;
    }
}

fn parse_alpha_gen(
    shader: &mut Shader,
    stage: &mut ShaderStage,
    parser: &mut Parser,
    cursor: &mut Option<&[u8]>,
) {
    let Some(gen_tok) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
        return;
    };
    if gen_tok.eq_ignore_ascii_case("wave") {
        stage.alpha_wave = parse_wave_form(parser, cursor);
        stage.alpha_gen = AlphaGen::Waveform;
    } else if gen_tok.eq_ignore_ascii_case("const") {
        let val =
            next_token_str(parser, cursor, LineBreaks::SameLine).map_or(0.0, |t| parse_f32(&t));
        stage.constant_color[3] = f32_to_u8_scaled(val);
        stage.alpha_gen = AlphaGen::Const;
    } else if gen_tok.eq_ignore_ascii_case("identity") {
        stage.alpha_gen = AlphaGen::Identity;
    } else if gen_tok.eq_ignore_ascii_case("entity") {
        stage.alpha_gen = AlphaGen::Entity;
    } else if gen_tok.eq_ignore_ascii_case("oneMinusEntity") {
        stage.alpha_gen = AlphaGen::OneMinusEntity;
    } else if gen_tok.eq_ignore_ascii_case("vertex") {
        stage.alpha_gen = AlphaGen::Vertex;
    } else if gen_tok.eq_ignore_ascii_case("lightingSpecular") {
        stage.alpha_gen = AlphaGen::LightingSpecular;
    } else if gen_tok.eq_ignore_ascii_case("oneMinusVertex") {
        stage.alpha_gen = AlphaGen::OneMinusVertex;
    } else if gen_tok.eq_ignore_ascii_case("portal") {
        stage.alpha_gen = AlphaGen::Portal;
        shader.portal_range =
            next_token_str(parser, cursor, LineBreaks::SameLine).map_or(256.0, |t| parse_f32(&t));
    }
}

fn parse_blend_func(
    parser: &mut Parser,
    cursor: &mut Option<&[u8]>,
    blend_src_bits: &mut u32,
    blend_dst_bits: &mut u32,
    depth_mask_bits: &mut u32,
    depth_mask_explicit: DepthMaskExplicit,
) {
    let Some(blend_tok) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
        return;
    };
    if blend_tok.eq_ignore_ascii_case("add") {
        *blend_src_bits = GLS_SRCBLEND_ONE;
        *blend_dst_bits = GLS_DSTBLEND_ONE;
    } else if blend_tok.eq_ignore_ascii_case("filter") {
        *blend_src_bits = GLS_SRCBLEND_DST_COLOR;
        *blend_dst_bits = GLS_DSTBLEND_ZERO;
    } else if blend_tok.eq_ignore_ascii_case("blend") {
        *blend_src_bits = GLS_SRCBLEND_SRC_ALPHA;
        *blend_dst_bits = GLS_DSTBLEND_ONE_MINUS_SRC_ALPHA;
    } else {
        *blend_src_bits = name_to_src_blend(&blend_tok);
        let Some(dst_tok) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        *blend_dst_bits = name_to_dst_blend(&dst_tok);
    }
    if depth_mask_explicit == DepthMaskExplicit::Implicit {
        *depth_mask_bits = 0;
    }
}

fn parse_tc_gen(stage: &mut ShaderStage, parser: &mut Parser, cursor: &mut Option<&[u8]>) {
    let Some(gen_tok) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
        return;
    };
    if gen_tok.eq_ignore_ascii_case("environment") {
        stage.bundle[0].tc_gen = TcGen::EnvironmentMapped;
    } else if gen_tok.eq_ignore_ascii_case("lightmap") {
        stage.bundle[0].tc_gen = TcGen::Lightmap;
    } else if gen_tok.eq_ignore_ascii_case("texture") || gen_tok.eq_ignore_ascii_case("base") {
        stage.bundle[0].tc_gen = TcGen::Texture;
    } else if gen_tok.eq_ignore_ascii_case("vector") {
        let s_vec = parse_vector::<3>(parser, cursor).unwrap_or([0.0; 3]);
        let t_vec = parse_vector::<3>(parser, cursor).unwrap_or([0.0; 3]);
        stage.bundle[0].tc_gen = TcGen::Vector([s_vec, t_vec]);
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum DepthMaskExplicit {
    Implicit,
    Explicit,
}

fn parse_stage_map(
    stage: &mut ShaderStage,
    token: &str,
    parser: &mut Parser,
    cursor: &mut Option<&[u8]>,
) -> bool {
    if token.eq_ignore_ascii_case("map") {
        let Some(map_name) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return false;
        };
        if map_name.eq_ignore_ascii_case("$whiteimage") {
            stage.bundle[0].image_names.push("$whiteimage".to_owned());
        } else if map_name.eq_ignore_ascii_case("$lightmap") {
            stage.bundle[0].is_lightmap = true;
            stage.bundle[0].image_names.push("$lightmap".to_owned());
        } else {
            stage.bundle[0].image_names.push(map_name);
        }
    } else if token.eq_ignore_ascii_case("clampmap") {
        let Some(map_name) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return false;
        };
        stage.bundle[0].is_clamp = true;
        stage.bundle[0].image_names.push(map_name);
    } else if token.eq_ignore_ascii_case("animMap") {
        let Some(freq_tok) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return false;
        };
        stage.bundle[0].image_animation_speed = parse_f32(&freq_tok);
        while let Some(img_tok) = next_token_str(parser, cursor, LineBreaks::SameLine) {
            if stage.bundle[0].image_names.len() < MAX_IMAGE_ANIMATIONS {
                stage.bundle[0].image_names.push(img_tok);
            }
        }
    } else if token.eq_ignore_ascii_case("videoMap") {
        let Some(vid_tok) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return false;
        };
        stage.bundle[0].is_video_map = true;
        stage.bundle[0].video_map_name = Some(vid_tok.clone());
        stage.bundle[0].image_names.push(vid_tok);
    }
    true
}

fn parse_stage(
    shader: &mut Shader,
    stage: &mut ShaderStage,
    parser: &mut Parser,
    cursor: &mut Option<&[u8]>,
) -> bool {
    let mut depth_mask_bits = GLS_DEPTHMASK_TRUE;
    let mut blend_src_bits = 0_u32;
    let mut blend_dst_bits = 0_u32;
    let mut atest_bits = 0_u32;
    let mut depth_func_bits = 0_u32;
    let mut depth_mask_explicit = DepthMaskExplicit::Implicit;

    stage.active = true;

    loop {
        let Some(token) = next_token_str(parser, cursor, LineBreaks::Allow) else {
            return false;
        };
        if token == "}" {
            break;
        }

        if token.eq_ignore_ascii_case("map")
            || token.eq_ignore_ascii_case("clampmap")
            || token.eq_ignore_ascii_case("animMap")
            || token.eq_ignore_ascii_case("videoMap")
        {
            if !parse_stage_map(stage, &token, parser, cursor) {
                return false;
            }
        } else if token.eq_ignore_ascii_case("alphaFunc") {
            let Some(func_tok) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
                return false;
            };
            atest_bits = name_to_afunc(&func_tok);
        } else if token.eq_ignore_ascii_case("depthfunc") {
            let Some(func_tok) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
                return false;
            };
            if func_tok.eq_ignore_ascii_case("lequal") {
                depth_func_bits = 0;
            } else if func_tok.eq_ignore_ascii_case("equal") {
                depth_func_bits = GLS_DEPTHFUNC_EQUAL;
            }
        } else if token.eq_ignore_ascii_case("detail") {
            stage.is_detail = true;
        } else if token.eq_ignore_ascii_case("blendfunc") {
            parse_blend_func(
                parser,
                cursor,
                &mut blend_src_bits,
                &mut blend_dst_bits,
                &mut depth_mask_bits,
                depth_mask_explicit,
            );
        } else if token.eq_ignore_ascii_case("rgbGen") {
            parse_rgb_gen(stage, parser, cursor);
        } else if token.eq_ignore_ascii_case("alphaGen") {
            parse_alpha_gen(shader, stage, parser, cursor);
        } else if token.eq_ignore_ascii_case("texgen") || token.eq_ignore_ascii_case("tcGen") {
            parse_tc_gen(stage, parser, cursor);
        } else if token.eq_ignore_ascii_case("tcMod") {
            parse_tex_mod(parser, cursor, stage);
        } else if token.eq_ignore_ascii_case("depthwrite") {
            depth_mask_bits = GLS_DEPTHMASK_TRUE;
            depth_mask_explicit = DepthMaskExplicit::Explicit;
        } else {
            return false;
        }
    }

    if stage.rgb_gen == RgbGen::Bad {
        if blend_src_bits == 0
            || blend_src_bits == GLS_SRCBLEND_ONE
            || blend_src_bits == GLS_SRCBLEND_SRC_ALPHA
        {
            stage.rgb_gen = RgbGen::IdentityLighting;
        } else {
            stage.rgb_gen = RgbGen::Identity;
        }
    }

    if blend_src_bits == GLS_SRCBLEND_ONE && blend_dst_bits == GLS_DSTBLEND_ZERO {
        blend_src_bits = 0;
        blend_dst_bits = 0;
        depth_mask_bits = GLS_DEPTHMASK_TRUE;
    }

    if stage.alpha_gen == AlphaGen::Identity
        && matches!(stage.rgb_gen, RgbGen::Identity | RgbGen::LightingDiffuse)
    {
        stage.alpha_gen = AlphaGen::Skip;
    }

    stage.state_bits =
        depth_mask_bits | blend_src_bits | blend_dst_bits | atest_bits | depth_func_bits;
    true
}

fn parse_deform(shader: &mut Shader, parser: &mut Parser, cursor: &mut Option<&[u8]>) {
    let Some(token) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
        return;
    };
    if shader.deforms.len() >= MAX_SHADER_DEFORMS {
        skip_rest_of_line(parser, cursor);
        return;
    }

    let deform = if token.eq_ignore_ascii_case("projectionShadow") {
        Some(DeformStage::ProjectionShadow)
    } else if token.eq_ignore_ascii_case("autosprite") {
        Some(DeformStage::Autosprite)
    } else if token.eq_ignore_ascii_case("autosprite2") {
        Some(DeformStage::Autosprite2)
    } else if token.len() >= 4 && token[..4].eq_ignore_ascii_case("text") {
        let idx = token
            .as_bytes()
            .get(4)
            .and_then(|&b| b.checked_sub(b'0'))
            .filter(|&d| d <= 7)
            .map_or(0, usize::from);
        Some(DeformStage::Text(idx))
    } else if token.eq_ignore_ascii_case("bulge") {
        let Some(w) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        let Some(h) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        let Some(s) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        Some(DeformStage::Bulge {
            width: parse_f32(&w),
            height: parse_f32(&h),
            speed: parse_f32(&s),
        })
    } else if token.eq_ignore_ascii_case("wave") {
        let Some(div_tok) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        let div = parse_f32(&div_tok);
        let spread = if div == 0.0 { 100.0 } else { 1.0 / div };
        let wave = parse_wave_form(parser, cursor);
        Some(DeformStage::Wave { spread, wave })
    } else if token.eq_ignore_ascii_case("normal") {
        let Some(amp) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        let Some(freq) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        Some(DeformStage::Normals {
            amplitude: parse_f32(&amp),
            frequency: parse_f32(&freq),
        })
    } else if token.eq_ignore_ascii_case("move") {
        let Some(x) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        let Some(y) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        let Some(z) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
            return;
        };
        let wave = parse_wave_form(parser, cursor);
        Some(DeformStage::Move {
            move_vector: [parse_f32(&x), parse_f32(&y), parse_f32(&z)],
            wave,
        })
    } else {
        None
    };

    if let Some(d) = deform {
        shader.deforms.push(d);
    }
}

fn parse_sky_parms(shader: &mut Shader, parser: &mut Parser, cursor: &mut Option<&[u8]>) {
    const SUFFIXES: [&str; 6] = ["rt", "bk", "lf", "ft", "up", "dn"];

    let Some(outer) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
        return;
    };
    if outer != "-" {
        for (i, suf) in SUFFIXES.iter().enumerate() {
            shader.sky.outerbox[i] = Some(format!("{outer}_{suf}.tga"));
        }
    }

    let Some(cloud_tok) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
        return;
    };
    let cloud = parse_f32(&cloud_tok);
    shader.sky.cloud_height = if cloud == 0.0 { 512.0 } else { cloud };

    let Some(inner) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
        return;
    };
    if inner != "-" {
        for (i, suf) in SUFFIXES.iter().enumerate() {
            shader.sky.innerbox[i] = Some(format!("{inner}_{suf}.tga"));
        }
    }

    shader.is_sky = true;
}

fn parse_sort(shader: &mut Shader, parser: &mut Parser, cursor: &mut Option<&[u8]>) {
    let Some(token) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
        return;
    };
    shader.sort = if token.eq_ignore_ascii_case("portal") {
        ShaderSort::Portal.as_f32()
    } else if token.eq_ignore_ascii_case("sky") {
        ShaderSort::Environment.as_f32()
    } else if token.eq_ignore_ascii_case("opaque") {
        ShaderSort::Opaque.as_f32()
    } else if token.eq_ignore_ascii_case("decal") {
        ShaderSort::Decal.as_f32()
    } else if token.eq_ignore_ascii_case("seeThrough") {
        ShaderSort::SeeThrough.as_f32()
    } else if token.eq_ignore_ascii_case("banner") {
        ShaderSort::Banner.as_f32()
    } else if token.eq_ignore_ascii_case("additive") {
        ShaderSort::Blend1.as_f32()
    } else if token.eq_ignore_ascii_case("nearest") {
        ShaderSort::Nearest.as_f32()
    } else if token.eq_ignore_ascii_case("underwater") {
        ShaderSort::Underwater.as_f32()
    } else {
        parse_f32(&token)
    };
}

const INFO_PARMS: &[(&str, u32, u32)] = &[
    ("water", 0, CONTENTS_WATER),
    ("slime", 0, CONTENTS_SLIME),
    ("lava", 0, CONTENTS_LAVA),
    ("playerclip", 0, CONTENTS_PLAYERCLIP),
    ("monsterclip", 0, CONTENTS_MONSTERCLIP),
    ("nodrop", 0, CONTENTS_NODROP),
    ("nonsolid", SURF_NONSOLID, 0),
    ("origin", 0, CONTENTS_ORIGIN),
    ("trans", 0, CONTENTS_TRANSLUCENT),
    ("detail", 0, CONTENTS_DETAIL),
    ("structural", 0, CONTENTS_STRUCTURAL),
    ("areaportal", 0, CONTENTS_AREAPORTAL),
    ("clusterportal", 0, CONTENTS_CLUSTERPORTAL),
    ("donotenter", 0, CONTENTS_DONOTENTER),
    ("fog", 0, CONTENTS_FOG),
    ("sky", SURF_SKY, 0),
    ("lightfilter", SURF_LIGHTFILTER, 0),
    ("alphashadow", SURF_ALPHASHADOW, 0),
    ("hint", SURF_HINT, 0),
    ("slick", SURF_SLICK, 0),
    ("noimpact", SURF_NOIMPACT, 0),
    ("nomarks", SURF_NOMARKS, 0),
    ("ladder", SURF_LADDER, 0),
    ("nodamage", SURF_NODAMAGE, 0),
    ("metalsteps", SURF_METALSTEPS, 0),
    ("flesh", SURF_FLESH, 0),
    ("nosteps", SURF_NOSTEPS, 0),
    ("nodraw", SURF_NODRAW, 0),
    ("pointlight", SURF_POINTLIGHT, 0),
    ("nolightmap", SURF_NOLIGHTMAP, 0),
    ("nodlight", SURF_NODLIGHT, 0),
    ("dust", SURF_DUST, 0),
];

fn parse_surface_parm(shader: &mut Shader, parser: &mut Parser, cursor: &mut Option<&[u8]>) {
    let Some(token) = next_token_str(parser, cursor, LineBreaks::SameLine) else {
        return;
    };
    for &(name, surf, contents) in INFO_PARMS {
        if token.eq_ignore_ascii_case(name) {
            shader.surface_flags |= surf;
            shader.content_flags |= contents;
            break;
        }
    }
}

fn parse_shader(shader: &mut Shader, text: &str) -> bool {
    let mut parser = Parser::new();
    parser.begin_parse_session(shader.name.as_bytes());
    let mut cursor = Some(text.as_bytes());

    let Some(open) = next_token_str(&mut parser, &mut cursor, LineBreaks::Allow) else {
        return false;
    };
    if open != "{" {
        return false;
    }

    loop {
        let Some(token) = next_token_str(&mut parser, &mut cursor, LineBreaks::Allow) else {
            return false;
        };
        if token == "}" {
            break;
        }
        if token == "{" {
            if shader.stages.len() >= MAX_SHADER_STAGES {
                return false;
            }
            let mut stage = ShaderStage::default();
            if !parse_stage(shader, &mut stage, &mut parser, &mut cursor) {
                return false;
            }
            stage.active = true;
            shader.stages.push(stage);
        } else if (token.len() >= 3 && token[..3].eq_ignore_ascii_case("qer"))
            || token.eq_ignore_ascii_case("q3map_sun")
            || token.eq_ignore_ascii_case("q3map_sunExt")
        {
            skip_rest_of_line(&mut parser, &mut cursor);
        } else if token.eq_ignore_ascii_case("deformVertexes") {
            parse_deform(shader, &mut parser, &mut cursor);
        } else if token.eq_ignore_ascii_case("tesssize") {
            skip_rest_of_line(&mut parser, &mut cursor);
        } else if token.eq_ignore_ascii_case("clampTime") {
            if let Some(val) = next_token_str(&mut parser, &mut cursor, LineBreaks::SameLine) {
                shader.clamp_time = parse_f64(&val);
            }
        } else if token.len() >= 5 && token[..5].eq_ignore_ascii_case("q3map") {
            skip_rest_of_line(&mut parser, &mut cursor);
        } else if token.eq_ignore_ascii_case("surfaceParm") {
            parse_surface_parm(shader, &mut parser, &mut cursor);
        } else if token.eq_ignore_ascii_case("nomipmaps") {
            shader.no_mip_maps = true;
            shader.no_pic_mip = true;
        } else if token.eq_ignore_ascii_case("nopicmip") {
            shader.no_pic_mip = true;
        } else if token.eq_ignore_ascii_case("polygonOffset") {
            shader.polygon_offset = true;
        } else if token.eq_ignore_ascii_case("entityMergable") {
            shader.entity_mergable = true;
        } else if token.eq_ignore_ascii_case("fogParms") {
            let Some(color) = parse_vector::<3>(&mut parser, &mut cursor) else {
                return false;
            };
            shader.fog_parms.color = color;
            if let Some(depth_tok) = next_token_str(&mut parser, &mut cursor, LineBreaks::SameLine)
            {
                shader.fog_parms.depth_for_opaque = parse_f32(&depth_tok);
            }
            skip_rest_of_line(&mut parser, &mut cursor);
        } else if token.eq_ignore_ascii_case("portal") {
            shader.sort = ShaderSort::Portal.as_f32();
        } else if token.eq_ignore_ascii_case("skyparms") {
            parse_sky_parms(shader, &mut parser, &mut cursor);
        } else if token.eq_ignore_ascii_case("light") {
            let _ = next_token_str(&mut parser, &mut cursor, LineBreaks::SameLine);
        } else if token.eq_ignore_ascii_case("cull") {
            if let Some(cull_tok) = next_token_str(&mut parser, &mut cursor, LineBreaks::SameLine) {
                if cull_tok.eq_ignore_ascii_case("none")
                    || cull_tok.eq_ignore_ascii_case("twosided")
                    || cull_tok.eq_ignore_ascii_case("disable")
                {
                    shader.cull_type = CullType::TwoSided;
                } else if cull_tok.eq_ignore_ascii_case("back")
                    || cull_tok.eq_ignore_ascii_case("backside")
                    || cull_tok.eq_ignore_ascii_case("backsided")
                {
                    shader.cull_type = CullType::BackSided;
                }
            }
        } else if token.eq_ignore_ascii_case("sort") {
            parse_sort(shader, &mut parser, &mut cursor);
        } else {
            return false;
        }
    }

    if shader.stages.is_empty() && !shader.is_sky && (shader.content_flags & CONTENTS_FOG) == 0 {
        return false;
    }

    shader.explicitly_defined = true;
    true
}

/// Check if `filename` ends with `.shader` (case-insensitive).
#[must_use]
pub fn is_shader_file(filename: &str) -> bool {
    is_ext(filename.as_bytes(), b".shader", filename.len())
}
