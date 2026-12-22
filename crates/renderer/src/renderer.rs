//! Complete Quake III Arena renderer (`Q3Renderer<G: GlApi>`) implementing [`RefExport`]
//! (`tr_init.c`, `tr_cmds.c`, `tr_main.c`, `tr_backend.c`, `tr_shade.c`, `tr_sky.c`, `tr_model.c`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use ioq3_qcommon::files::FileSystem;
use ioq3_qcommon::pak::PakSet;
use ioq3_qcommon::q_math::{dot_product, vector_length, vector_subtract};

use crate::curve::{DEFAULT_LOD_CURVE_ERROR, lod_error_for_volume};
use crate::effects::{
    DEFAULT_GAMMA, EntityPerspective, GammaTable, MAX_GAMMA, MIN_GAMMA, ProjectionShadowPass,
    STENCIL_SHADOW_MIN_BITS, ShadowMode as EffectsShadowMode, StencilShadowPass, VideoMapTexture,
    VideoMapUpdate,
};
use crate::flares::{FlareConfig, FlareManager, IqmModel};
use crate::frustum::{
    CullResult, ViewParms, cull_local_box, rotate_for_entity, rotate_for_viewer, setup_projection,
};
use crate::gl_state::{
    DepthRangeMode, GL_COLOR_BUFFER_BIT, GL_DEPTH_BUFFER_BIT, GL_MODELVIEW, GL_PROJECTION, GlApi,
    GlDriverInfo, GlStateTracker, MipmapFilter, MultisampleMode, PolygonOffsetMode,
    TextureWrapMode, WindingMode,
};
use crate::gl2_pipeline::{
    EntityShadowCaster, Gl2Capabilities, Gl2FramePipeline, Gl2Settings, RendererBackend,
    StageFogMode, StageLightingKind,
};
use crate::image_proc::{
    RgbaImageData, create_default_image, create_dlight_image, create_fog_image, create_white_image,
    decode_rgba_image,
};
use crate::light::{self, DLight, EntityLight as LightSample, LightingParams, transform_dlights};
use crate::marks::{self, MarkSurface, MarkVert};
use crate::model::{Md3Model, Skin, resolve_frame_index};
use crate::noise::NoiseTable;
use crate::scene::{Draw2dCmd, DrawSurf, DrawSurfKey, DrawSurfKind, SceneState};
use crate::shade_calc::{
    WaveTables, calc_modulate_alphas_by_fog, calc_modulate_colors_by_fog,
    calc_modulate_rgbas_by_fog,
};
use crate::shader::{
    Acff, AlphaGen, CONTENTS_FOG, CullType, FogPass, GLS_DEPTHFUNC_EQUAL, GLS_DEPTHMASK_TRUE,
    GLS_DEPTHTEST_DISABLE, GLS_DSTBLEND_BITS, GLS_DSTBLEND_ONE, GLS_DSTBLEND_ONE_MINUS_SRC_ALPHA,
    GLS_DSTBLEND_SRC_COLOR, GLS_DSTBLEND_ZERO, GLS_SRCBLEND_BITS, GLS_SRCBLEND_DST_COLOR,
    GLS_SRCBLEND_ONE, GLS_SRCBLEND_SRC_ALPHA, GLS_SRCBLEND_ZERO, LIGHTMAP_2D, LIGHTMAP_NONE,
    MipMode, RgbGen, SURF_NODLIGHT, SURF_NODRAW, SURF_SKY, Shader, ShaderError, ShaderRegistry,
    ShaderSort, ShaderStage, TextureBundle,
};
use crate::sky::{SkyBoxFace, SkyCloudMesh};
use crate::tess::{DlightBackfaceMode, FogEyePosition, ShaderCommands};
use crate::types::{
    EntityLight, GlConfig, MAX_DLIGHTS, MarkFragment, Orientation, PolyVert, QHandle,
    RDF_HYPERSPACE, RDF_NOWORLDMODEL, REFENTITYNUM_WORLD, RF_DEPTHHACK, RF_FIRST_PERSON,
    RF_THIRD_PERSON, RefDef, RefEntity, RefEntityType, RefExport, StereoFrame,
};
use crate::video_map_player::VideoMapPlayer;
use crate::world::{RenderWorld, VisibleSurface, WorldError, WorldSurface};

const DEFAULT_ZNEAR: f32 = 4.0;
const MIN_ZFAR: f32 = 2048.0;
const DEFAULT_NO_WORLD_ZFAR: f32 = 8192.0;
const DEFAULT_MAP_OVERBRIGHT_BITS: u8 = 2;
const DEFAULT_WINDOWED_OVERBRIGHT_BITS: u8 = 0;
const DLIGHT_FLARE_ID_BASE: usize = 1 << 30;
/// 1-based handle for the internal `<stencil shadow>` shader registered at index `1` in [`ShaderRegistry::new`].
const STENCIL_SHADOW_SHADER_HANDLE: QHandle = QHandle::new(2);
const Q3_IMAGE_EXTENSIONS: [&str; 4] = [".tga", ".jpg", ".png", ".jpeg"];

/// Asset lookup abstraction used by [`Q3Renderer`] to load BSP maps, MD3/IQM models,
/// skins, and texture image bytes without tying the renderer to a single filesystem type.
pub trait AssetSource: fmt::Debug {
    /// Read raw file bytes by virtual Quake III path (case-insensitive).
    fn read_file(&self, path: &str) -> Option<Vec<u8>>;

    /// Load texture image bytes using Quake III's extension fallback (`.tga`, `.jpg`, `.png`, `.jpeg`).
    fn load_texture(&self, name: &str) -> Option<Vec<u8>> {
        let trimmed = strip_image_extension(name);
        if let Some(bytes) = self.read_file(name) {
            return Some(bytes);
        }
        for ext in Q3_IMAGE_EXTENSIONS {
            let candidate = format!("{trimmed}{ext}");
            if let Some(bytes) = self.read_file(&candidate) {
                return Some(bytes);
            }
        }
        None
    }

    /// Return whether a texture image exists for `name` (used for implicit BSP/model shaders).
    fn has_texture(&self, name: &str) -> bool {
        self.load_texture(name).is_some()
    }
}

impl AssetSource for PakSet {
    fn read_file(&self, path: &str) -> Option<Vec<u8>> {
        self.read_file(path).ok().flatten()
    }

    fn load_texture(&self, name: &str) -> Option<Vec<u8>> {
        self.load_texture(name).ok().flatten()
    }
}

impl AssetSource for Arc<PakSet> {
    fn read_file(&self, path: &str) -> Option<Vec<u8>> {
        (**self).read_file(path).ok().flatten()
    }

    fn load_texture(&self, name: &str) -> Option<Vec<u8>> {
        (**self).load_texture(name).ok().flatten()
    }
}

impl AssetSource for FileSystem {
    fn read_file(&self, path: &str) -> Option<Vec<u8>> {
        self.read_file(path).ok().flatten()
    }
}

/// Empty [`AssetSource`] returning `None` for all queries (useful for synthetic headless tests).
#[derive(Clone, Copy, Debug, Default)]
pub struct EmptyAssets;

impl AssetSource for EmptyAssets {
    fn read_file(&self, _path: &str) -> Option<Vec<u8>> {
        None
    }
}

/// In-memory case-insensitive [`AssetSource`] for unit and integration tests.
#[derive(Clone, Debug, Default)]
pub struct MemoryAssets {
    files: HashMap<String, Vec<u8>>,
}

impl MemoryAssets {
    /// Create an empty in-memory asset store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert a virtual file path and its bytes.
    pub fn insert(&mut self, path: &str, bytes: Vec<u8>) {
        self.files.insert(normalize_asset_path(path), bytes);
    }
}

impl AssetSource for MemoryAssets {
    fn read_file(&self, path: &str) -> Option<Vec<u8>> {
        self.files.get(&normalize_asset_path(path)).cloned()
    }
}

/// Frame statistics reported by [`Q3Renderer::last_frame_stats`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RenderFrameStats {
    pub draw_surfs_rendered: usize,
    pub stages_drawn: usize,
    pub triangles_drawn: usize,
    pub portals_rendered: usize,
    pub cmds_2d_drawn: usize,
    pub flares_drawn: usize,
    pub sky_drawn: bool,
    pub stencil_shadow_volumes_drawn: usize,
    pub stencil_shadow_finish_drawn: bool,
}

#[derive(Clone, Copy)]
struct PendingWorldFlare {
    surface_id: usize,
    origin: [f32; 3],
    normal: [f32; 3],
    color: [f32; 3],
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
enum PicmipPolicy {
    Apply,
    Skip,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct TextureCacheKey {
    name: String,
    mip: MipmapFilter,
    wrap: TextureWrapMode,
    picmip: PicmipPolicy,
}

#[derive(Clone, Debug)]
struct CachedTexture {
    tex_id: u32,
    source_name: String,
    registered_rgba: Option<RgbaImageData>,
}

#[derive(Clone, Debug)]
enum RegisteredModel {
    Brush(usize),
    Md3 {
        model: Md3Model,
        surface_shaders: Vec<QHandle>,
    },
    Iqm(IqmModel),
}

#[derive(Clone, Copy, PartialEq)]
enum ClearBehavior {
    ColorAndDepth([f32; 4]),
    DepthOnly,
}

/// Sky rendering mode (`r_fastsky`: `Normal` draws skybox/clouds, `Fast` skips sky draws).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SkyRenderMode {
    /// Draw authentic skybox cube and cloud dome (`r_fastsky 0`).
    #[default]
    Normal,
    /// Skip sky geometry and clear to solid background (`r_fastsky 1`).
    Fast,
}

/// Window presentation mode recorded in [`GlConfig::is_fullscreen`] (`r_fullscreen`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FullscreenMode {
    /// Windowed display (`r_fullscreen 0`).
    #[default]
    Windowed,
    /// Fullscreen display (`r_fullscreen 1`).
    Fullscreen,
}

impl FullscreenMode {
    /// Convert a Quake cvar integer (`0` = windowed, nonzero = fullscreen).
    #[must_use]
    pub const fn from_cvar_int(value: i32) -> Self {
        if value != 0 {
            Self::Fullscreen
        } else {
            Self::Windowed
        }
    }

    /// Whether this mode represents fullscreen presentation.
    #[must_use]
    pub const fn is_fullscreen(self) -> bool {
        matches!(self, Self::Fullscreen)
    }
}

/// World surface lighting mode (`r_vertexLight`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum VertexLightMode {
    /// Use BSP lightmaps (`r_vertexLight 0`).
    #[default]
    Lightmap,
    /// Collapse lightmap stages into BSP vertex colors (`r_vertexLight 1`).
    Vertex,
}

impl VertexLightMode {
    /// Convert a Quake cvar integer (`0` = lightmap, nonzero = vertex lighting).
    #[must_use]
    pub const fn from_cvar_int(value: i32) -> Self {
        if value != 0 {
            Self::Vertex
        } else {
            Self::Lightmap
        }
    }

    /// Whether vertex lighting is active.
    #[must_use]
    pub const fn is_vertex(self) -> bool {
        matches!(self, Self::Vertex)
    }
}

/// Dynamic point lighting toggle (`r_dynamiclight`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DynamicLightMode {
    /// Project dynamic lights onto opaque world surfaces (`r_dynamiclight 1`, default).
    #[default]
    Enabled,
    /// Disable dynamic light projection (`r_dynamiclight 0`).
    Disabled,
}

impl DynamicLightMode {
    /// Convert a Quake cvar integer (`0` = disabled, nonzero = enabled).
    #[must_use]
    pub const fn from_cvar_int(value: i32) -> Self {
        if value != 0 {
            Self::Enabled
        } else {
            Self::Disabled
        }
    }

    /// Whether dynamic lights are enabled.
    #[must_use]
    pub const fn is_enabled(self) -> bool {
        matches!(self, Self::Enabled)
    }
}

/// Entity shadow rendering mode (`r_shadows` in `tr_init.c`, `tr_mesh.c`, `tr_shadows.c`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ShadowRenderMode {
    /// No renderer shadow passes (`r_shadows 0` or cgame-only blob mark `r_shadows 1`).
    #[default]
    Off,
    /// Two-pass extruded hardware stencil shadow volumes (`r_shadows 2`, `RB_ShadowTessEnd` +
    /// `RB_ShadowFinish`).
    Stencil,
    /// Planar ground-projected entity shadows (`r_shadows 3`, `RB_ProjectionShadowDeform`).
    Projected,
}

impl ShadowRenderMode {
    /// Convert a Quake III `r_shadows` / `cg_shadows` integer cvar value.
    #[must_use]
    pub const fn from_cvar_int(value: i32) -> Self {
        match value {
            2 => Self::Stencil,
            3 => Self::Projected,
            _ => Self::Off,
        }
    }

    /// Map to the lower-level [`crate::effects::ShadowMode`] pass selector.
    #[must_use]
    pub const fn to_effects_mode(self) -> EffectsShadowMode {
        match self {
            Self::Off => EffectsShadowMode::None,
            Self::Stencil => EffectsShadowMode::StencilVolume,
            Self::Projected => EffectsShadowMode::Projection,
        }
    }
}

/// Complete Quake III Arena OpenGL 1.x renderer implementing [`RefExport`].
///
/// Generic over [`GlApi`], allowing production rendering with [`crate::gl_state::SystemGl`]
/// and headless verification with [`crate::gl_state::MockGl`].
pub struct Q3Renderer<G: GlApi> {
    gl: GlStateTracker<G>,
    gl_config: GlConfig,
    assets: Box<dyn AssetSource>,
    shaders: ShaderRegistry,
    world: Option<RenderWorld>,
    scene: SceneState,
    tess: ShaderCommands,
    wave_tables: WaveTables,
    noise: NoiseTable,
    flares: FlareManager,
    flare_config: FlareConfig,
    models: Vec<RegisteredModel>,
    model_by_name: HashMap<String, QHandle>,
    skins: Vec<Skin>,
    skin_by_name: HashMap<String, QHandle>,
    textures: HashMap<TextureCacheKey, CachedTexture>,
    /// Fast zero-allocation lookup cache from raw shader image name to resolved GL texture ID.
    raw_tex_id_cache: HashMap<String, (MipmapFilter, TextureWrapMode, PicmipPolicy, u32)>,
    lightmap_tex_ids: Vec<u32>,
    white_tex_id: u32,
    default_tex_id: u32,
    dlight_tex_id: u32,
    fog_tex_id: u32,
    cinematic_tex: VideoMapTexture,
    video_maps: VideoMapPlayer,
    draw_color_2d: [f32; 4],
    map_overbright_bits: u8,
    overbright_bits: u8,
    software_gamma: f32,
    software_gamma_table: GammaTable,
    picmip: u32,
    vertex_light: VertexLightMode,
    sky_mode: SkyRenderMode,
    dynamic_lights: DynamicLightMode,
    shadow_mode: ShadowRenderMode,
    lod_curve_error: f32,
    gl2: Gl2FramePipeline,
    driver_info_applied: bool,
    frame_count: i32,
    last_time_ms: i32,
    stats: RenderFrameStats,
}

impl<G: GlApi + fmt::Debug> fmt::Debug for Q3Renderer<G> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Q3Renderer")
            .field("gl_config", &self.gl_config)
            .field("backend", &self.gl2.effective_backend())
            .field("shader_count", &self.shaders.shader_count())
            .field("world_loaded", &self.world.is_some())
            .field("models", &self.models.len())
            .field("skins", &self.skins.len())
            .field("textures", &self.textures.len())
            .field("lightmaps", &self.lightmap_tex_ids.len())
            .field("video_maps", &self.video_maps.active_count())
            .field("frame_count", &self.frame_count)
            .finish_non_exhaustive()
    }
}

impl<G: GlApi> Q3Renderer<G> {
    /// Construct a renderer backed by a Quake III [`PakSet`], preloading all `scripts/*.shader`
    /// definitions and initializing default OpenGL state and built-in procedural textures.
    ///
    /// # Errors
    ///
    /// Returns [`ShaderError`] if reading `.shader` scripts from `paks` fails.
    pub fn from_pak_set(
        gl: G,
        paks: Arc<PakSet>,
        width: i32,
        height: i32,
    ) -> Result<Self, ShaderError> {
        let shaders = ShaderRegistry::from_pak_set(&paks)?;
        Ok(Self::with_assets(
            gl,
            shaders,
            Box::new(paks),
            width,
            height,
        ))
    }

    /// Replace the backing [`PakSet`] and refresh `scripts/*.shader` definitions
    /// after hot-loading newly downloaded `.pk3` archives, preserving all
    /// previously issued shader/texture/model handles.
    ///
    /// # Errors
    ///
    /// Returns [`ShaderError`] if reading `.shader` scripts from `paks` fails.
    pub fn set_assets(&mut self, paks: Arc<PakSet>) -> Result<(), ShaderError> {
        self.shaders.reload_shader_texts_from_pak_set(&paks)?;
        self.assets = Box::new(paks);
        self.video_maps.clear_missing();
        Ok(())
    }

    /// Construct a renderer with an explicit [`ShaderRegistry`] and [`AssetSource`].
    #[must_use]
    pub fn with_assets(
        gl: G,
        shaders: ShaderRegistry,
        assets: Box<dyn AssetSource>,
        width: i32,
        height: i32,
    ) -> Self {
        let width = width.max(1);
        let height = height.max(1);
        let mut tracker = GlStateTracker::new(gl);
        tracker.set_default_state();

        let white_tex_id = tracker.upload_rgba_texture(
            &create_white_image(),
            MipmapFilter::NoMipmap,
            TextureWrapMode::Repeat,
        );
        let default_tex_id = tracker.upload_rgba_texture(
            &create_default_image(),
            MipmapFilter::Mipmapped,
            TextureWrapMode::Repeat,
        );
        let dlight_tex_id = tracker.upload_rgba_texture(
            &create_dlight_image(),
            MipmapFilter::NoMipmap,
            TextureWrapMode::ClampToEdge,
        );
        let fog_tex_id = tracker.upload_rgba_texture(
            &create_fog_image(),
            MipmapFilter::NoMipmap,
            TextureWrapMode::ClampToEdge,
        );

        let gl_config = GlConfig {
            renderer_string: "ioq3-renderer (Rust GL1)".to_owned(),
            vendor_string: "ioquake3-rs".to_owned(),
            version_string: "1.3".to_owned(),
            max_texture_size: 2048,
            num_texture_units: 2,
            color_bits: 32,
            depth_bits: 24,
            stencil_bits: 8,
            vid_width: width,
            vid_height: height,
            window_aspect: i32_to_f32(width) / i32_to_f32(height),
            display_frequency: 60,
            is_fullscreen: false,
            stereo_enabled: false,
        };

        Self {
            gl: tracker,
            gl_config,
            assets,
            shaders,
            world: None,
            scene: SceneState::new(),
            tess: ShaderCommands::new(),
            wave_tables: WaveTables::new(),
            noise: NoiseTable::new(1001),
            flares: FlareManager::new(),
            flare_config: FlareConfig::default(),
            models: Vec::new(),
            model_by_name: HashMap::new(),
            skins: Vec::new(),
            skin_by_name: HashMap::new(),
            textures: HashMap::new(),
            raw_tex_id_cache: HashMap::new(),
            lightmap_tex_ids: Vec::new(),
            white_tex_id,
            default_tex_id,
            dlight_tex_id,
            fog_tex_id,
            cinematic_tex: VideoMapTexture::new("*cinematic"),
            video_maps: VideoMapPlayer::new(),
            draw_color_2d: [1.0, 1.0, 1.0, 1.0],
            map_overbright_bits: DEFAULT_MAP_OVERBRIGHT_BITS,
            overbright_bits: DEFAULT_WINDOWED_OVERBRIGHT_BITS,
            software_gamma: DEFAULT_GAMMA,
            software_gamma_table: GammaTable::new(DEFAULT_GAMMA, 0),
            picmip: 0,
            vertex_light: VertexLightMode::Lightmap,
            sky_mode: SkyRenderMode::Normal,
            dynamic_lights: DynamicLightMode::Enabled,
            shadow_mode: ShadowRenderMode::Off,
            lod_curve_error: DEFAULT_LOD_CURVE_ERROR,
            gl2: Gl2FramePipeline::new(),
            driver_info_applied: false,
            frame_count: 0,
            last_time_ms: 0,
            stats: RenderFrameStats::default(),
        }
    }

    /// Construct a minimal headless renderer with empty assets and default shaders.
    #[must_use]
    pub fn headless(gl: G, width: i32, height: i32) -> Self {
        Self::with_assets(
            gl,
            ShaderRegistry::new(),
            Box::new(EmptyAssets),
            width,
            height,
        )
    }

    /// Update viewport dimensions stored in [`GlConfig`].
    pub fn set_viewport(&mut self, width: i32, height: i32) {
        let w = width.max(1);
        let h = height.max(1);
        self.gl_config.vid_width = w;
        self.gl_config.vid_height = h;
        self.gl_config.window_aspect = i32_to_f32(w) / i32_to_f32(h);
    }

    /// Update viewport dimensions in [`GlConfig`] and issue `glViewport` immediately.
    pub fn set_vid_size(&mut self, width: i32, height: i32) {
        let w = width.max(1);
        let h = height.max(1);
        self.gl_config.vid_width = w;
        self.gl_config.vid_height = h;
        self.gl_config.window_aspect = i32_to_f32(w) / i32_to_f32(h);
        self.gl.set_2d_view(w, h);
    }

    /// Record whether the active video window is fullscreen in [`GlConfig`].
    pub const fn set_fullscreen(&mut self, mode: FullscreenMode) {
        self.gl_config.is_fullscreen = mode.is_fullscreen();
    }

    /// Current renderer [`GlConfig`].
    #[must_use]
    pub const fn gl_config(&self) -> &GlConfig {
        &self.gl_config
    }

    /// Configure vertex lighting (`r_vertexLight`).
    pub const fn set_vertex_light(&mut self, mode: VertexLightMode) {
        self.vertex_light = mode;
    }

    /// Current vertex lighting mode (`r_vertexLight`).
    #[must_use]
    pub const fn vertex_light(&self) -> VertexLightMode {
        self.vertex_light
    }

    /// Configure BSP lightmap shift (`map_overbright_bits`) and multitexture combine scale
    /// (`overbright_bits`).
    pub const fn set_overbright(&mut self, map_overbright_bits: u8, overbright_bits: u8) {
        self.map_overbright_bits = if map_overbright_bits > 3 {
            3
        } else {
            map_overbright_bits
        };
        self.overbright_bits = if overbright_bits > 2 {
            2
        } else {
            overbright_bits
        };
    }

    /// Configure `r_overBrightBits` (clamped to `0..=2`).
    ///
    /// Applied both to multitexture `GL_RGB_SCALE` and to the effective BSP lightmap shift
    /// (`map_overbright_bits.saturating_sub(overbright_bits)`) on map load, matching
    /// `R_ColorShiftLightingBytes` in `tr_bsp.c`.
    pub const fn set_overbright_bits(&mut self, bits: i32) {
        self.overbright_bits = if bits <= 0 {
            0
        } else if bits >= 2 {
            2
        } else {
            1
        };
    }

    /// Current `r_overBrightBits` setting (`0..=2`).
    #[must_use]
    pub const fn overbright_bits(&self) -> u8 {
        self.overbright_bits
    }

    /// Current `r_mapOverBrightBits` setting (`0..=3`).
    #[must_use]
    pub const fn map_overbright_bits(&self) -> u8 {
        self.map_overbright_bits
    }

    /// Effective BSP lightmap shift (`r_mapOverBrightBits - r_overBrightBits`, saturated at `0`)
    /// applied on map load (`R_ColorShiftLightingBytes` in `tr_bsp.c`).
    #[must_use]
    pub const fn effective_map_overbright_bits(&self) -> u8 {
        self.map_overbright_bits
            .saturating_sub(self.overbright_bits)
    }

    /// Configure software gamma fallback (`r_gamma`, clamped to `0.5..=3.0`).
    ///
    /// Used when hardware `SDL_SetWindowBrightness` fails (common on Wayland): updates the
    /// 256-entry [`GammaTable`] LUT and applies a fullscreen fixed-function brightness/gamma
    /// modulation pass in [`RefExport::end_frame`] whenever `gamma != 1.0`.
    pub fn set_software_gamma(&mut self, gamma: f32) {
        let clamped = if gamma.is_finite() {
            gamma.clamp(MIN_GAMMA, MAX_GAMMA)
        } else {
            DEFAULT_GAMMA
        };
        self.software_gamma = clamped;
        self.software_gamma_table = GammaTable::new(clamped, 0);
    }

    /// Current clamped software gamma value (`0.5..=3.0`, default `1.0`).
    #[must_use]
    pub const fn software_gamma(&self) -> f32 {
        self.software_gamma
    }

    /// 256-entry RGB software gamma lookup table computed for [`Self::software_gamma`].
    #[must_use]
    pub const fn software_gamma_table(&self) -> &GammaTable {
        &self.software_gamma_table
    }

    /// Apply the active software gamma lookup table in place to RGBA8 pixels when `gamma != 1.0`.
    pub fn apply_software_gamma_rgba(&self, rgba: &mut [u8]) {
        if (self.software_gamma - DEFAULT_GAMMA).abs() > 0.001 {
            self.software_gamma_table.apply_rgba(rgba);
        }
    }

    /// Configure live lens-flare corona rendering (`r_flares`, `r_flareSize`, `r_flareFade`,
    /// `r_flareCoeff`).
    pub fn set_flare_config(&mut self, config: FlareConfig) {
        let sanitized = config.sanitized();
        if !sanitized.enabled {
            self.flares.clear();
        }
        self.flare_config = sanitized;
    }

    /// Current live lens-flare configuration.
    #[must_use]
    pub const fn flare_config(&self) -> FlareConfig {
        self.flare_config
    }

    /// Enable or disable hardware MSAA (`GL_MULTISAMPLE`, `r_ext_multisample`).
    pub fn set_multisample(&mut self, mode: MultisampleMode) {
        self.gl.set_multisample(mode);
    }

    /// Whether hardware MSAA (`GL_MULTISAMPLE`) is enabled on this renderer.
    #[must_use]
    pub const fn is_multisample_enabled(&self) -> bool {
        self.gl.is_multisample_enabled()
    }

    /// Configure texture detail reduction (`r_picmip`, clamped to `0..=16`).
    ///
    /// Changing `r_picmip` immediately re-uploads all cached picmip-eligible mipmapped
    /// world/model textures at the new downsampled resolution (and restores full resolution when
    /// lowered back toward `0`), while leaving `NoMipmap` 2D HUD/UI/font/lightmap textures and
    /// `nopicmip` shaders untouched.
    pub fn set_picmip(&mut self, picmip: u32) {
        let clamped = picmip.min(16);
        if self.picmip == clamped {
            return;
        }
        self.picmip = clamped;
        let _ = self.reload_picmip_textures();
    }

    /// Re-upload all cached picmip-eligible mipmapped textures at the current [`Self::picmip`]
    /// level, returning the number of textures re-uploaded to OpenGL.
    ///
    /// `NoMipmap` textures (HUD, UI, font, skybox, lightmaps) and `nopicmip` shader textures are
    /// never modified.
    pub fn reload_picmip_textures(&mut self) -> usize {
        let mut keys: Vec<TextureCacheKey> = self
            .textures
            .keys()
            .filter(|key| key.mip == MipmapFilter::Mipmapped && key.picmip == PicmipPolicy::Apply)
            .cloned()
            .collect();
        keys.sort_by(|a, b| a.name.cmp(&b.name));

        let mut reloaded = 0_usize;
        for key in keys {
            let Some((old_tex_id, source_name, registered_rgba)) =
                self.textures.get(&key).map(|entry| {
                    (
                        entry.tex_id,
                        entry.source_name.clone(),
                        entry.registered_rgba.clone(),
                    )
                })
            else {
                continue;
            };

            self.delete_if_non_builtin(old_tex_id);

            let source_img = registered_rgba.or_else(|| {
                self.assets
                    .load_texture(&source_name)
                    .and_then(|bytes| decode_rgba_image(&bytes).ok())
            });

            let new_tex_id = source_img.map_or(self.default_tex_id, |img| {
                let adjusted = apply_picmip_downscale(img, key.mip, self.picmip);
                reloaded = reloaded.saturating_add(1);
                self.gl.upload_rgba_texture(&adjusted, key.mip, key.wrap)
            });

            if let Some(entry) = self.textures.get_mut(&key) {
                entry.tex_id = new_tex_id;
            }
        }
        self.raw_tex_id_cache.clear();
        reloaded
    }

    fn delete_if_non_builtin(&mut self, tex_id: u32) {
        if tex_id == 0
            || tex_id == self.white_tex_id
            || tex_id == self.default_tex_id
            || tex_id == self.dlight_tex_id
            || tex_id == self.fog_tex_id
        {
            return;
        }
        self.gl.delete_texture(tex_id);
    }

    /// Current `r_picmip` level (`0..=16`).
    #[must_use]
    pub const fn picmip(&self) -> u32 {
        self.picmip
    }

    /// Configure fast-sky mode (`r_fastsky`).
    pub const fn set_fastsky(&mut self, mode: SkyRenderMode) {
        self.sky_mode = mode;
    }

    /// Current fast-sky mode (`r_fastsky`).
    #[must_use]
    pub const fn fastsky(&self) -> SkyRenderMode {
        self.sky_mode
    }

    /// Configure dynamic point lighting (`r_dynamiclight`).
    pub const fn set_dynamic_lights(&mut self, mode: DynamicLightMode) {
        self.dynamic_lights = mode;
    }

    /// Current dynamic point lighting mode (`r_dynamiclight`).
    #[must_use]
    pub const fn dynamic_lights(&self) -> DynamicLightMode {
        self.dynamic_lights
    }

    /// Select the active renderer backend (`cl_renderer opengl1|opengl2`).
    ///
    /// When [`RendererBackend::OpenGl2`] is selected on a GL 2.1+/GLSL-capable context,
    /// core GLSL shader programs are synthesized and cached immediately. If the active
    /// context lacks GLSL support, the pipeline automatically and safely falls back to
    /// [`RendererBackend::OpenGl1`].
    pub fn set_renderer_backend(&mut self, backend: RendererBackend) {
        let effective = self.gl2.set_backend(backend);
        self.sync_synthetic_gl_config(effective);
    }

    /// Requested renderer backend (`cl_renderer`).
    #[must_use]
    pub const fn renderer_backend(&self) -> RendererBackend {
        self.gl2.requested_backend()
    }

    /// Effective renderer backend after checking OpenGL 2.1+/GLSL capabilities.
    #[must_use]
    pub const fn effective_renderer_backend(&self) -> RendererBackend {
        self.gl2.effective_backend()
    }

    /// Update live `OpenGL2` settings (`r_hdr`, `r_sunShadows`, `r_pshadowDist`,
    /// `r_normalMapping`, `r_specularMapping`, `r_autoExposure`).
    pub fn set_gl2_settings(&mut self, settings: Gl2Settings) {
        self.gl2.set_settings(settings);
    }

    /// Current live `OpenGL2` settings.
    #[must_use]
    pub const fn gl2_settings(&self) -> Gl2Settings {
        self.gl2.settings()
    }

    /// Override detected OpenGL 2.1+/GLSL context capabilities (useful for tests and probing).
    pub fn set_gl2_capabilities(&mut self, capabilities: Gl2Capabilities) {
        self.gl2.set_capabilities(capabilities);
        let effective = self.gl2.effective_backend();
        self.sync_synthetic_gl_config(effective);
    }

    /// Apply queried OpenGL driver strings and limits from the active context, updating
    /// [`GlConfig`] and probing GL 2.1+/GLSL capabilities for safe `OpenGl2` fallback.
    pub fn apply_driver_info(&mut self, info: &GlDriverInfo) {
        if !info.vendor.is_empty() {
            self.gl_config.vendor_string.clone_from(&info.vendor);
        }
        if !info.renderer.is_empty() {
            self.gl_config.renderer_string.clone_from(&info.renderer);
        }
        if !info.version.is_empty() {
            self.gl_config.version_string.clone_from(&info.version);
        }
        if info.max_texture_size > 0 {
            self.gl_config.max_texture_size = info.max_texture_size;
        }
        if info.max_texture_units > 0 {
            self.gl_config.num_texture_units = info.max_texture_units;
        }
        self.driver_info_applied = true;
        self.gl2
            .set_capabilities(Gl2Capabilities::from_driver_info(info));
    }

    /// Borrow the live `OpenGL2` frame pipeline state (GLSL cache, shadow cascades, pshadows, HDR).
    #[must_use]
    pub const fn gl2_pipeline(&self) -> &Gl2FramePipeline {
        &self.gl2
    }

    /// Mutably borrow the live `OpenGL2` frame pipeline state.
    pub const fn gl2_pipeline_mut(&mut self) -> &mut Gl2FramePipeline {
        &mut self.gl2
    }

    fn sync_synthetic_gl_config(&mut self, effective: RendererBackend) {
        if self.driver_info_applied {
            return;
        }
        effective
            .renderer_label()
            .clone_into(&mut self.gl_config.renderer_string);
        self.gl_config.version_string = if effective.is_opengl2() {
            let caps = self.gl2.capabilities();
            format!(
                "{}.{} GLSL {}",
                caps.gl_major, caps.gl_minor, caps.glsl_version
            )
        } else {
            "1.3".to_owned()
        };
    }

    /// Configure entity shadow rendering mode (`r_shadows` / `cg_shadows`).
    pub const fn set_shadow_mode(&mut self, mode: ShadowRenderMode) {
        self.shadow_mode = mode;
    }

    /// Current entity shadow rendering mode (`r_shadows` / `cg_shadows`).
    #[must_use]
    pub const fn shadow_mode(&self) -> ShadowRenderMode {
        self.shadow_mode
    }

    /// Upload and cache a raw RGBA texture under `name`, returning its GL texture ID.
    ///
    /// When `mip == MipmapFilter::Mipmapped`, the uploaded pixels respect [`Self::picmip`] and the
    /// original full-resolution RGBA image is retained so subsequent [`Self::set_picmip`] calls
    /// can downscale or restore full sharpness without reloading from disk.
    pub fn register_rgba_texture(
        &mut self,
        name: &str,
        img: &RgbaImageData,
        mip: MipmapFilter,
        wrap: TextureWrapMode,
    ) -> u32 {
        let picmip = if mip == MipmapFilter::Mipmapped {
            PicmipPolicy::Apply
        } else {
            PicmipPolicy::Skip
        };
        let adjusted = apply_picmip_downscale(
            img.clone(),
            mip,
            effective_picmip_level(self.picmip, picmip),
        );
        let tex_id = self.gl.upload_rgba_texture(&adjusted, mip, wrap);
        let key = TextureCacheKey {
            name: normalize_texture_name(name),
            mip,
            wrap,
            picmip,
        };
        let registered_rgba = if picmip == PicmipPolicy::Apply {
            Some(img.clone())
        } else {
            None
        };
        if let Some(prev) = self.textures.insert(
            key,
            CachedTexture {
                tex_id,
                source_name: name.to_owned(),
                registered_rgba,
            },
        ) {
            self.delete_if_non_builtin(prev.tex_id);
        }
        self.raw_tex_id_cache.clear();
        tex_id
    }

    /// Load a BSP map directly from raw IBSP v46 bytes, uploading lightmaps and registering
    /// inline brush submodels `*1..*N`.
    ///
    /// # Errors
    ///
    /// Returns [`WorldError`] if the BSP buffer is malformed.
    pub fn load_world_bytes(&mut self, bsp_bytes: &[u8]) -> Result<(), WorldError> {
        // Release previous lightmap textures from GL.
        for tex_id in self.lightmap_tex_ids.drain(..) {
            if tex_id != 0 {
                self.gl.delete_texture(tex_id);
            }
        }
        // Reset active world `videoMap` decoders and release their GL textures.
        self.video_maps.clear(&mut self.gl);

        let exists_cache: RefCell<HashMap<String, bool>> = RefCell::new(HashMap::new());
        let assets = self.assets.as_ref();
        let image_exists = |name: &str| -> bool {
            let key = normalize_texture_name(name);
            if let Some(&cached) = exists_cache.borrow().get(&key) {
                return cached;
            }
            let found = assets.has_texture(name);
            exists_cache.borrow_mut().insert(key, found);
            found
        };

        let effective_map_overbright = self.effective_map_overbright_bits();
        let world = RenderWorld::load_with_images(
            bsp_bytes,
            &mut self.shaders,
            effective_map_overbright,
            &image_exists,
        )?;

        self.lightmap_tex_ids.reserve(world.lightmaps().len());
        for lm in world.lightmaps() {
            let tex_id = self.gl.upload_rgba_texture(
                lm,
                MipmapFilter::NoMipmap,
                TextureWrapMode::ClampToEdge,
            );
            self.lightmap_tex_ids.push(tex_id);
        }

        // Register inline brush submodels `*1..*N`.
        for idx in 1..world.models().len() {
            let name = format!("*{idx}");
            let handle = self.push_model_entry(&name, RegisteredModel::Brush(idx));
            let _ = handle;
        }

        self.world = Some(world);
        self.flares.clear();
        Ok(())
    }

    /// Read back an RGBA8 rectangle from the framebuffer (for screenshots / verification).
    pub fn read_pixels_rgba(&mut self, x: i32, y: i32, width: i32, height: i32) -> Vec<u8> {
        self.gl.read_pixels_rgba(x, y, width, height)
    }

    /// Access the currently loaded [`RenderWorld`], if any.
    #[must_use]
    pub const fn world(&self) -> Option<&RenderWorld> {
        self.world.as_ref()
    }

    /// Access the active [`ShaderRegistry`].
    #[must_use]
    pub const fn shaders(&self) -> &ShaderRegistry {
        &self.shaders
    }

    /// Access the live in-world `videoMap` `RoQ` stream player.
    #[must_use]
    pub const fn video_maps(&self) -> &VideoMapPlayer {
        &self.video_maps
    }

    /// Number of currently cached GL textures (`imagelist` / `gfxinfo`).
    #[must_use]
    pub fn texture_count(&self) -> usize {
        self.textures.len()
    }

    /// Sorted list of cached texture names (`imagelist`).
    #[must_use]
    pub fn texture_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.textures.keys().map(|key| key.name.clone()).collect();
        names.sort();
        names.dedup();
        names
    }

    /// Sorted list of registered model names (`modellist`).
    #[must_use]
    pub fn model_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.model_by_name.keys().cloned().collect();
        names.sort();
        names
    }

    /// Number of registered `.skin` files (`skinlist` / `gfxinfo`).
    #[must_use]
    pub fn skin_count(&self) -> usize {
        self.skins.len()
    }

    /// Access the underlying [`GlStateTracker`].
    #[must_use]
    pub const fn gl_state(&self) -> &GlStateTracker<G> {
        &self.gl
    }

    /// Mutably access the underlying [`GlStateTracker`].
    pub const fn gl_state_mut(&mut self) -> &mut GlStateTracker<G> {
        &mut self.gl
    }

    /// Statistics from the most recently rendered frame.
    #[must_use]
    pub const fn last_frame_stats(&self) -> RenderFrameStats {
        self.stats
    }

    /// Built-in white texture GL ID.
    #[must_use]
    pub const fn white_tex_id(&self) -> u32 {
        self.white_tex_id
    }

    /// Built-in default checkerboard texture GL ID.
    #[must_use]
    pub const fn default_tex_id(&self) -> u32 {
        self.default_tex_id
    }

    /// Built-in dynamic light texture GL ID.
    #[must_use]
    pub const fn dlight_tex_id(&self) -> u32 {
        self.dlight_tex_id
    }

    /// Built-in fog attenuation table texture GL ID.
    #[must_use]
    pub const fn fog_tex_id(&self) -> u32 {
        self.fog_tex_id
    }

    /// Upload (when `frame_tick` advances) and queue a fullscreen/letterboxed 2D draw of a
    /// raw RGBA8888 cinematic video frame (`RE_StretchRaw` / `CIN_DrawCinematic`).
    pub fn draw_cinematic_frame(
        &mut self,
        rect: [f32; 4],
        frame_tick: u64,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> bool {
        let tex_id = match self.cinematic_tex.update_rgba_for_tick(
            &mut self.gl,
            frame_tick,
            width,
            height,
            rgba,
        ) {
            VideoMapUpdate::Uploaded(id) | VideoMapUpdate::Cached(id) => id,
            VideoMapUpdate::InvalidFrame => return false,
        };
        let [x, y, w, h] = rect;
        self.scene
            .push_2d(Draw2dCmd::StretchRawTex { x, y, w, h, tex_id });
        true
    }

    /// Release the cached cinematic texture slot and reset its frame tick counter.
    pub fn reset_cinematic_texture(&mut self) {
        self.cinematic_tex.release(&mut self.gl);
    }

    /// Flush any queued 2D commands immediately in painter's order.
    pub fn flush_2d(&mut self) {
        let cmds = self.scene.take_2d_cmds();
        if cmds.is_empty() {
            return;
        }
        let width = self.gl_config.vid_width;
        let height = self.gl_config.vid_height;
        self.gl.set_2d_view(width, height);
        let shader_time = f64::from(self.last_time_ms) * 0.001;

        for cmd in cmds {
            match cmd {
                Draw2dCmd::SetColor(rgba) => {
                    self.draw_color_2d = rgba.unwrap_or([1.0, 1.0, 1.0, 1.0]);
                }
                Draw2dCmd::StretchPic {
                    x,
                    y,
                    w,
                    h,
                    s1,
                    t1,
                    s2,
                    t2,
                    shader,
                } => {
                    self.draw_stretch_pic_cmd(shader, [x, y, w, h], [s1, t1, s2, t2], shader_time);
                    self.stats.cmds_2d_drawn = self.stats.cmds_2d_drawn.saturating_add(1);
                }
                Draw2dCmd::StretchRawTex { x, y, w, h, tex_id } => {
                    self.gl.draw_stretch_pic_2d(
                        tex_id,
                        [1.0, 1.0, 1.0, 1.0],
                        [x, y, w, h],
                        [0.0, 0.0, 1.0, 1.0],
                    );
                    self.stats.cmds_2d_drawn = self.stats.cmds_2d_drawn.saturating_add(1);
                }
            }
        }
    }

    fn push_model_entry(&mut self, name: &str, entry: RegisteredModel) -> QHandle {
        let key = normalize_asset_path(name);
        if let Some(&existing) = self.model_by_name.get(&key) {
            if let Some(idx) = handle_to_zero_index(existing)
                && let Some(slot) = self.models.get_mut(idx)
            {
                *slot = entry;
            }
            return existing;
        }
        self.models.push(entry);
        let handle = i32::try_from(self.models.len()).map_or(QHandle::INVALID, QHandle::new);
        self.model_by_name.insert(key, handle);
        handle
    }

    fn resolve_shader_by_handle(&self, handle: QHandle) -> &Shader {
        let idx = usize::try_from(handle.raw()).unwrap_or(0);
        self.shaders.resolve(idx)
    }

    fn resolve_shader_arc(&self, handle: QHandle) -> Arc<Shader> {
        let idx = usize::try_from(handle.raw()).unwrap_or(0);
        self.shaders.resolve_arc(idx)
    }

    fn resolve_texture_id(
        &mut self,
        image_name: &str,
        mip: MipmapFilter,
        wrap: TextureWrapMode,
        picmip: PicmipPolicy,
    ) -> u32 {
        let effective_policy = if mip == MipmapFilter::Mipmapped {
            picmip
        } else {
            PicmipPolicy::Skip
        };
        if let Some(&(cached_mip, cached_wrap, cached_policy, cached_id)) =
            self.raw_tex_id_cache.get(image_name)
            && cached_mip == mip
            && cached_wrap == wrap
            && cached_policy == effective_policy
        {
            return cached_id;
        }

        let normalized = normalize_texture_name(image_name);
        if normalized.is_empty()
            || normalized == "*white"
            || normalized == "white"
            || normalized == "$whiteimage"
        {
            return self.white_tex_id;
        }
        if normalized == "*default" {
            return self.default_tex_id;
        }
        if normalized == "*dlight" {
            return self.dlight_tex_id;
        }
        if normalized == "*fog" {
            return self.fog_tex_id;
        }

        let key = TextureCacheKey {
            name: normalized,
            mip,
            wrap,
            picmip: effective_policy,
        };
        if let Some(cached) = self.textures.get(&key) {
            let id = cached.tex_id;
            self.raw_tex_id_cache
                .insert(image_name.to_owned(), (mip, wrap, effective_policy, id));
            return id;
        }

        let level = effective_picmip_level(self.picmip, effective_policy);
        let tex_id = self
            .assets
            .load_texture(image_name)
            .and_then(|bytes| decode_rgba_image(&bytes).ok())
            .map_or(self.default_tex_id, |img| {
                let adjusted = apply_picmip_downscale(img, mip, level);
                self.gl.upload_rgba_texture(&adjusted, mip, wrap)
            });

        self.textures.insert(
            key,
            CachedTexture {
                tex_id,
                source_name: image_name.to_owned(),
                registered_rgba: None,
            },
        );
        self.raw_tex_id_cache
            .insert(image_name.to_owned(), (mip, wrap, effective_policy, tex_id));
        tex_id
    }

    fn resolve_bundle_texture_id(
        &mut self,
        bundle: &TextureBundle,
        lightmap_index: i32,
        shader_time: f64,
        mip: MipmapFilter,
        picmip: PicmipPolicy,
    ) -> u32 {
        if bundle.is_lightmap {
            return self.lightmap_tex_id(lightmap_index);
        }
        if bundle.is_video_map {
            let video_name = bundle
                .video_map_name
                .as_deref()
                .or_else(|| bundle.image_names.first().map(String::as_str))
                .unwrap_or("");
            return self
                .video_maps
                .resolve_texture_id(
                    video_name,
                    self.last_time_ms,
                    self.assets.as_ref(),
                    &mut self.gl,
                )
                .unwrap_or(self.default_tex_id);
        }
        let image_name = select_bundle_image_name(bundle, shader_time);
        if image_name.is_empty() {
            return self.default_tex_id;
        }
        let wrap = if bundle.is_clamp {
            TextureWrapMode::ClampToEdge
        } else {
            TextureWrapMode::Repeat
        };
        self.resolve_texture_id(image_name, mip, wrap, picmip)
    }

    fn lightmap_tex_id(&self, lightmap_index: i32) -> u32 {
        usize::try_from(lightmap_index)
            .ok()
            .and_then(|idx| self.lightmap_tex_ids.get(idx).copied())
            .filter(|&id| id != 0)
            .unwrap_or(self.white_tex_id)
    }

    fn draw_stretch_pic_cmd(
        &mut self,
        shader_handle: QHandle,
        rect: [f32; 4],
        uv: [f32; 4],
        shader_time: f64,
    ) {
        let shader = self.resolve_shader_arc(shader_handle);
        if shader.stages.is_empty() {
            self.gl
                .draw_stretch_pic_2d(self.white_tex_id, self.draw_color_2d, rect, uv);
            return;
        }

        let [x, y, w, h] = rect;
        let [s1, t1, s2, t2] = uv;
        let color_u8 = [
            float_color_to_u8(self.draw_color_2d[0]),
            float_color_to_u8(self.draw_color_2d[1]),
            float_color_to_u8(self.draw_color_2d[2]),
            float_color_to_u8(self.draw_color_2d[3]),
        ];

        self.tess.clear();
        self.tess.shader_time = shader_time - shader.time_offset;
        self.tess.xyz.extend_from_slice(&[
            [x, y, 0.0],
            [x + w, y, 0.0],
            [x + w, y + h, 0.0],
            [x, y + h, 0.0],
        ]);
        self.tess.normal.resize(4, [0.0, 0.0, 1.0]);
        self.tess
            .tex_coords
            .extend_from_slice(&[[s1, t1], [s2, t1], [s2, t2], [s1, t2]]);
        self.tess
            .lightmap_coords
            .extend_from_slice(&[[s1, t1], [s2, t1], [s2, t2], [s1, t2]]);
        self.tess.vertex_colors.resize(4, color_u8);
        self.tess.indices.extend_from_slice(&[3, 0, 2, 2, 0, 1]);

        let default_light = LightSample::default();
        for stage in &shader.stages {
            if !stage.active {
                continue;
            }
            let tex_id = self.resolve_bundle_texture_id(
                &stage.bundle[0],
                LIGHTMAP_2D,
                self.tess.shader_time,
                MipmapFilter::NoMipmap,
                PicmipPolicy::Skip,
            );
            self.tess.evaluate_stage(
                stage,
                &self.wave_tables,
                &self.noise,
                [0.0; 3],
                color_u8,
                [0.0, 0.0],
                &default_light,
            );
            // Modulate identity 2D stages by `RE_SetColor` unless vertex/entity color already applied.
            if matches!(stage.rgb_gen, RgbGen::Identity | RgbGen::IdentityLighting) {
                for px in &mut self.tess.stage_colors {
                    px[0] = color_u8[0];
                    px[1] = color_u8[1];
                    px[2] = color_u8[2];
                }
            }
            if matches!(stage.alpha_gen, AlphaGen::Identity | AlphaGen::Skip) {
                for px in &mut self.tess.stage_colors {
                    px[3] = color_u8[3];
                }
            }
            // Preserve each stage's parsed blend bits (matching `RB_StretchPic` / `RB_IterateStagesGeneric`):
            // implicit `LIGHTMAP_2D` shaders already carry `SRC_ALPHA | ONE_MINUS_SRC_ALPHA`,
            // while explicit opaque 2D shaders (e.g., `console` stage 0 with `blendFunc GL_ONE GL_ZERO`,
            // `menuback`) intentionally leave blend bits 0 so `GL_BLEND` is disabled and non-255
            // texture alpha channels (such as `gfx/misc/console01.tga`) do not bleed through.
            let state_bits = (stage.state_bits | GLS_DEPTHTEST_DISABLE) & !GLS_DEPTHMASK_TRUE;
            self.gl.draw_single_stage(
                state_bits,
                CullType::TwoSided,
                tex_id,
                &self.tess.xyz,
                &self.tess.stage_tex_coords,
                &self.tess.stage_colors,
                &self.tess.indices,
            );
        }
    }

    fn build_main_view_parms(&self, refdef: &RefDef) -> ViewParms {
        let vid_h = self.gl_config.vid_height.max(1);
        let gl_y = vid_h - (refdef.y + refdef.height);
        let mut view = ViewParms {
            viewport_x: refdef.x,
            viewport_y: gl_y,
            viewport_width: refdef.width.max(1),
            viewport_height: refdef.height.max(1),
            fov_x: refdef.fov_x.clamp(1.0, 179.0),
            fov_y: refdef.fov_y.clamp(1.0, 179.0),
            pvs_origin: refdef.vieworg,
            ..ViewParms::default()
        };
        view.or.origin = refdef.vieworg;
        view.or.axis = refdef.viewaxis;

        rotate_for_viewer(&mut view);
        view.z_far = self.compute_z_far(&view, refdef.rdflags);
        setup_projection(&mut view, DEFAULT_ZNEAR);
        view
    }

    fn compute_z_far(&self, view: &ViewParms, rdflags: i32) -> f32 {
        if (rdflags & RDF_NOWORLDMODEL) != 0 {
            return DEFAULT_NO_WORLD_ZFAR;
        }
        let Some(world) = &self.world else {
            return DEFAULT_NO_WORLD_ZFAR;
        };
        let bounds = world.world_bounds();
        let mut max_dist_sq = 0.0_f32;
        for corner_idx in 0..8 {
            let corner = [
                bounds[corner_idx & 1][0],
                bounds[(corner_idx >> 1) & 1][1],
                bounds[(corner_idx >> 2) & 1][2],
            ];
            let delta = vector_subtract(&corner, &view.or.origin);
            let dist_sq = dot_product(&delta, &delta);
            if dist_sq > max_dist_sq {
                max_dist_sq = dist_sq;
            }
        }
        max_dist_sq.sqrt().max(MIN_ZFAR)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "full 3D view pass coordinates world culling, entities, portal pre-pass, sky, and sorted draw surfaces"
    )]
    fn render_view(
        &mut self,
        refdef: &RefDef,
        view: &ViewParms,
        clip_plane: Option<[f64; 4]>,
        clear_mode: ClearBehavior,
    ) {
        let world_dlights: Vec<DLight> = if self.dynamic_lights.is_enabled() {
            self.scene
                .lights
                .iter()
                .take(MAX_DLIGHTS)
                .map(|l| l.to_dlight())
                .collect()
        } else {
            Vec::new()
        };

        // Collect visible world + entity + poly draw surfaces for this view.
        let mut view_draw_surfs: Vec<DrawSurf> = Vec::new();
        let mut surf_dlight_bits: HashMap<(usize, usize), u32> = HashMap::new();
        let mut sky_shader: Option<QHandle> = None;
        let mut portal_plane: Option<([f32; 3], f32)> = None;
        let mut pending_flares: Vec<PendingWorldFlare> = Vec::new();
        let collect_flares = self.flare_config.enabled
            && !view.is_portal
            && (refdef.rdflags & RDF_NOWORLDMODEL) == 0;

        if (refdef.rdflags & RDF_NOWORLDMODEL) == 0
            && let Some(world) = &self.world
        {
            let visible = world.collect_visible_surfaces(view, &refdef.areamask, &world_dlights);
            view_draw_surfs.reserve(visible.len());
            for vis in visible {
                if collect_flares
                    && let Some(WorldSurface::Flare {
                        origin,
                        normal,
                        color,
                        ..
                    }) = world.surfaces().get(vis.surface_index)
                {
                    pending_flares.push(PendingWorldFlare {
                        surface_id: vis.surface_index,
                        origin: *origin,
                        normal: *normal,
                        color: *color,
                    });
                    continue;
                }
                self.push_world_visible_surf(
                    world,
                    vis,
                    &mut view_draw_surfs,
                    &mut surf_dlight_bits,
                    &mut sky_shader,
                    &mut portal_plane,
                );
            }
        }

        // Collect scene entities and compute per-entity LightGrid + DLight lighting.
        let mut entity_lights: HashMap<usize, LightSample> = HashMap::new();
        let entity_count = self.scene.entities.len();
        for ent_idx in 0..entity_count {
            let ent = self.scene.entities[ent_idx];
            let personal_model = !view.is_portal && (ent.renderfx & RF_THIRD_PERSON) != 0;
            if personal_model && self.shadow_mode != ShadowRenderMode::Projected {
                continue;
            }
            if view.is_portal && (ent.renderfx & RF_FIRST_PERSON) != 0 {
                continue;
            }
            self.collect_entity_draw_surfs(
                ent_idx,
                &ent,
                view,
                refdef.rdflags,
                &world_dlights,
                &mut view_draw_surfs,
                &mut surf_dlight_bits,
                &mut entity_lights,
            );
        }

        if !view.is_portal {
            let shadow_casters = if self.gl2.is_gl2_active() {
                self.collect_entity_shadow_casters(&entity_lights)
            } else {
                Vec::new()
            };
            let _ = self.gl2.begin_3d_frame(view, refdef.time, &shadow_casters);
        }

        // Collect discrete scene polygons (`RE_AddPolyToScene`).
        for (poly_idx, poly) in self.scene.polys.iter().enumerate() {
            if poly.verts.len() < 3 || !poly.shader.is_valid() {
                continue;
            }
            let shader = self.resolve_shader_by_handle(poly.shader);
            if (shader.surface_flags & SURF_NODRAW) != 0 {
                continue;
            }
            let key = DrawSurfKey {
                sort: sort_tier_from_f32(shader.sort),
                shader_index: usize_to_u16_sat(shader.sorted_index),
                entity_num: usize_to_u16_sat(REFENTITYNUM_WORLD),
                fog_index: 0,
                dlight_map: 0,
            };
            view_draw_surfs.push(DrawSurf {
                key,
                shader_handle: poly.shader,
                kind: DrawSurfKind::Poly(poly_idx),
            });
        }

        view_draw_surfs.sort_by_key(|s| s.key);

        // Portal / mirror pre-pass (`R_MirrorViewBySurface`).
        let mut portal_rendered = false;
        if !view.is_portal
            && let Some(plane) = portal_plane
        {
            self.scene.draw_surfs.clear();
            self.scene.draw_surfs.extend_from_slice(&view_draw_surfs);
            if let Some(mut portal_view) = self.scene.find_portal_view(view, plane, refdef.time) {
                let saved_pvs = portal_view.pvs_origin;
                rotate_for_viewer(&mut portal_view);
                portal_view.pvs_origin = saved_pvs;
                portal_view.z_far = self.compute_z_far(&portal_view, refdef.rdflags);
                setup_projection(&mut portal_view, DEFAULT_ZNEAR);

                let portal_clip = compute_portal_clip_plane(&portal_view, plane, &self.scene);
                self.gl.set_mirror_winding(if portal_view.is_mirror {
                    WindingMode::Mirrored
                } else {
                    WindingMode::Normal
                });
                self.render_view(refdef, &portal_view, Some(portal_clip), clear_mode);
                self.gl.set_mirror_winding(WindingMode::Normal);
                self.stats.portals_rendered = self.stats.portals_rendered.saturating_add(1);
                portal_rendered = true;
            }
        }

        // Configure viewport, projection, modelview, clip plane, and clear buffers.
        let viewport = [
            view.viewport_x,
            view.viewport_y,
            view.viewport_width,
            view.viewport_height,
        ];
        self.gl.set_3d_view(
            viewport,
            &view.projection_matrix,
            &view.world.model_matrix,
            clip_plane,
        );

        let stencil_clear = if self.gl_config.stencil_bits >= STENCIL_SHADOW_MIN_BITS {
            self.shadow_mode.to_effects_mode().clear_buffer_bits()
        } else {
            0
        };
        match (clear_mode, portal_rendered) {
            (ClearBehavior::ColorAndDepth(color), false) => {
                self.gl.clear_buffers(
                    GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT | stencil_clear,
                    Some(color),
                );
            }
            (ClearBehavior::ColorAndDepth(_), true) | (ClearBehavior::DepthOnly, _) => {
                self.gl
                    .clear_buffers(GL_DEPTH_BUFFER_BIT | stencil_clear, None);
            }
        }

        // Draw skybox + animated cloud dome first (behind world geometry), unless `r_fastsky 1`.
        if self.sky_mode == SkyRenderMode::Normal
            && let Some(sky_handle) = sky_shader
        {
            self.render_sky(sky_handle, view, refdef.time);
            self.stats.sky_drawn = true;
            // Restore main world modelview matrix after sky pass.
            self.gl.set_3d_view(
                viewport,
                &view.projection_matrix,
                &view.world.model_matrix,
                clip_plane,
            );
        }

        // Execute sorted draw surfaces.
        let mut active_entity: Option<usize> = Some(REFENTITYNUM_WORLD);
        let mut current_view_org = view.or.origin;
        let mut current_view_axis = view.or.axis;
        let mut current_dlights = world_dlights.clone();
        let mut stencil_volumes_submitted = false;

        let mut ds_idx = 0_usize;
        while ds_idx < view_draw_surfs.len() {
            let ds = &view_draw_surfs[ds_idx];
            ds_idx += 1;
            let is_shadow_surf = matches!(
                ds.kind,
                DrawSurfKind::StencilShadowMd3 { .. } | DrawSurfKind::ProjectionShadowMd3 { .. }
            );
            let shader = self.resolve_shader_arc(ds.shader_handle);
            if !is_shadow_surf && shader.is_sky {
                continue;
            }
            let fog_pass = effective_fog_pass(&shader);
            if !is_shadow_surf && shader.stages.is_empty() && fog_pass == FogPass::None {
                continue;
            }

            let ent_num = usize::from(ds.key.entity_num);
            if active_entity != Some(ent_num) {
                active_entity = Some(ent_num);
                if ent_num == REFENTITYNUM_WORLD {
                    self.gl.gl_mut().load_matrix_f(&view.world.model_matrix);
                    self.gl.set_depth_range(DepthRangeMode::Normal);
                    current_view_org = view.or.origin;
                    current_view_axis = view.or.axis;
                    current_dlights.clone_from(&world_dlights);
                } else if let Some(&ent) = self.scene.entities.get(ent_num) {
                    if ent.re_type == RefEntityType::Model {
                        let ent_or = rotate_for_entity(ent.origin, ent.axis, view);
                        self.gl.gl_mut().load_matrix_f(&ent_or.model_matrix);
                        current_view_org = ent_or.view_origin;
                        current_view_axis = view.or.axis;
                        current_dlights.clone_from(&world_dlights);
                        transform_dlights(&mut current_dlights, ent.origin, &ent.axis);
                    } else {
                        // Match `R_RotateForEntity` (`tr_main.c`): non-`RT_MODEL` entities
                        // (`Sprite`, `Beam`, `RailCore`, `RailRings`, `Lightning`) tessellate
                        // directly in world space and must use the world modelview matrix.
                        self.gl.gl_mut().load_matrix_f(&view.world.model_matrix);
                        current_view_org = view.or.origin;
                        current_view_axis = view.or.axis;
                        current_dlights.clone_from(&world_dlights);
                    }
                    self.gl
                        .set_depth_range(if (ent.renderfx & RF_DEPTHHACK) != 0 {
                            DepthRangeMode::DepthHack
                        } else {
                            DepthRangeMode::Normal
                        });
                }
            }

            self.gl.set_polygon_offset(if shader.polygon_offset {
                PolygonOffsetMode::Enabled {
                    factor: -1.0,
                    units: -2.0,
                }
            } else {
                PolygonOffsetMode::Disabled
            });

            let dlight_bits = match ds.kind {
                DrawSurfKind::WorldSurface(idx)
                | DrawSurfKind::BrushModelSurface {
                    surface_index: idx, ..
                } => surf_dlight_bits.get(&(ent_num, idx)).copied().unwrap_or(0),
                _ => 0,
            };

            let (lightmap_index, entity_rgba, entity_tc, entity_light) = self
                .prepare_surface_geometry(
                    ds,
                    &shader,
                    refdef.time,
                    current_view_org,
                    current_view_axis,
                    dlight_bits,
                    &entity_lights,
                );

            if self.tess.xyz.is_empty() || self.tess.indices.is_empty() {
                continue;
            }

            // Authentic Q3A `RB_RenderDrawSurfList` batching: merge consecutive world/brush
            // faces sharing the exact same shader, entity, fog, lightmap, and dlight bitmask
            // into one `tess` submission to slash draw-call and driver overhead.
            let mut batched_count = 1_usize;
            if shader.deforms.is_empty()
                && matches!(
                    ds.kind,
                    DrawSurfKind::WorldSurface(_) | DrawSurfKind::BrushModelSurface { .. }
                )
                && let Some(world) = &self.world
            {
                const MAX_BATCH_VERTS: usize = 1000;
                const MAX_BATCH_INDICES: usize = 6000;
                while ds_idx < view_draw_surfs.len() {
                    let next = &view_draw_surfs[ds_idx];
                    if next.shader_handle != ds.shader_handle
                        || next.key.entity_num != ds.key.entity_num
                        || next.key.fog_index != ds.key.fog_index
                    {
                        break;
                    }
                    let (DrawSurfKind::WorldSurface(next_surf_idx)
                    | DrawSurfKind::BrushModelSurface {
                        surface_index: next_surf_idx,
                        ..
                    }) = next.kind
                    else {
                        break;
                    };
                    let next_dlight_bits = surf_dlight_bits
                        .get(&(ent_num, next_surf_idx))
                        .copied()
                        .unwrap_or(0);
                    if next_dlight_bits != dlight_bits {
                        break;
                    }
                    let Some(next_surf) = world.surfaces().get(next_surf_idx) else {
                        break;
                    };
                    match next_surf {
                        WorldSurface::Face {
                            verts,
                            indices,
                            lightmap_index: lm,
                            ..
                        }
                        | WorldSurface::Triangles {
                            verts,
                            indices,
                            lightmap_index: lm,
                            ..
                        } if *lm == lightmap_index
                            && self.tess.xyz.len().saturating_add(verts.len())
                                <= MAX_BATCH_VERTS
                            && self.tess.indices.len().saturating_add(indices.len())
                                <= MAX_BATCH_INDICES =>
                        {
                            self.tess.add_draw_verts(verts, indices);
                            ds_idx += 1;
                            batched_count = batched_count.saturating_add(1);
                        }
                        _ => break,
                    }
                }
            }

            self.stats.draw_surfs_rendered =
                self.stats.draw_surfs_rendered.saturating_add(batched_count);
            match ds.kind {
                DrawSurfKind::StencilShadowMd3 { .. } => {
                    if self.render_stencil_shadow_surface(&entity_light) {
                        stencil_volumes_submitted = true;
                    }
                }
                DrawSurfKind::ProjectionShadowMd3 { .. } => {
                    self.render_projection_shadow_surface(ent_num, &entity_light);
                }
                _ => {
                    self.render_tess_stages(
                        &shader,
                        lightmap_index,
                        usize::from(ds.key.fog_index),
                        current_view_org,
                        current_view_axis,
                        entity_rgba,
                        entity_tc,
                        &entity_light,
                        &current_dlights,
                    );
                }
            }
        }

        // Restore world transform, depth range, and polygon offset cleanly.
        self.gl.gl_mut().load_matrix_f(&view.world.model_matrix);
        self.gl.set_depth_range(DepthRangeMode::Normal);
        self.gl.set_polygon_offset(PolygonOffsetMode::Disabled);

        // Post-scene fullscreen stencil shadow darkening pass (`RB_ShadowFinish`).
        if self.shadow_mode == ShadowRenderMode::Stencil
            && stencil_volumes_submitted
            && StencilShadowPass::execute_finish(
                &mut self.gl,
                self.white_tex_id,
                EffectsShadowMode::StencilDarken,
                self.gl_config.stencil_bits,
            )
        {
            self.stats.stencil_shadow_finish_drawn = true;
            self.gl.gl_mut().load_matrix_f(&view.world.model_matrix);
        }

        // Evaluate depth visibility and draw additive lens-flare coronas (`RB_RenderFlares`).
        if collect_flares {
            self.render_flares(&pending_flares, view, refdef.time);
        }

        // Apply optional GL2 HDR bloom/tone-map post-pass overlay for the main 3D view.
        if !view.is_portal && self.gl2.is_gl2_active() {
            let _ = self.gl2.apply_post_pass(
                &mut self.gl,
                self.white_tex_id,
                self.gl_config.vid_width,
                self.gl_config.vid_height,
            );
        }
    }

    fn render_flares(
        &mut self,
        world_flares: &[PendingWorldFlare],
        view: &ViewParms,
        view_time: i32,
    ) {
        for wf in world_flares {
            self.flares.add_flare(
                wf.surface_id,
                wf.origin,
                wf.color,
                Some(wf.normal),
                view,
                self.frame_count,
            );
        }
        for (dl_idx, light) in self.scene.lights.iter().enumerate().take(MAX_DLIGHTS) {
            if light.radius <= 0.0 {
                continue;
            }
            self.flares.add_flare(
                DLIGHT_FLARE_ID_BASE.saturating_add(dl_idx),
                light.origin,
                light.color,
                None,
                view,
                self.frame_count,
            );
        }

        let samples: Vec<(usize, f32, f32, bool)> = self
            .flares
            .flares()
            .iter()
            .filter(|f| f.in_portal == view.is_portal)
            .map(|f| {
                (
                    f.surface_id,
                    f.window_x,
                    f.window_y,
                    f.added_frame == self.frame_count,
                )
            })
            .collect();

        let min_x = view.viewport_x;
        let max_x = view
            .viewport_x
            .saturating_add(view.viewport_width.saturating_sub(1));
        let min_y = view.viewport_y;
        let max_y = view
            .viewport_y
            .saturating_add(view.viewport_height.saturating_sub(1));

        for (surface_id, wx, wy, active_this_frame) in samples {
            let depth = if active_this_frame {
                let px = f32_to_i32_round(wx).clamp(min_x, max_x);
                let py = f32_to_i32_round(wy).clamp(min_y, max_y);
                self.gl.read_depth_pixel(px, py)
            } else {
                0.0
            };
            self.flares.update_flare_visibility(
                surface_id,
                depth,
                view_time,
                self.flare_config.fade,
            );
        }

        let quads = self.flares.build_flare_quads(
            self.flare_config.size,
            self.flare_config.coeff,
            i32_to_f32(view.viewport_height),
        );
        if quads.is_empty() {
            return;
        }

        self.gl.set_flare_ortho([
            view.viewport_x,
            view.viewport_y,
            view.viewport_width,
            view.viewport_height,
        ]);
        let state_bits = GLS_SRCBLEND_ONE | GLS_DSTBLEND_ONE | GLS_DEPTHTEST_DISABLE;
        let indices = [0_u32, 1, 2, 0, 2, 3];
        for quad in &quads {
            let colors = [quad.color; 4];
            self.gl.draw_single_stage(
                state_bits,
                CullType::TwoSided,
                self.dlight_tex_id,
                &quad.verts,
                &quad.uv,
                &colors,
                &indices,
            );
            self.stats.stages_drawn = self.stats.stages_drawn.saturating_add(1);
            self.stats.triangles_drawn = self.stats.triangles_drawn.saturating_add(2);
            self.stats.flares_drawn = self.stats.flares_drawn.saturating_add(1);
        }

        self.gl.gl_mut().matrix_mode(GL_PROJECTION);
        self.gl.gl_mut().load_matrix_f(&view.projection_matrix);
        self.gl.gl_mut().matrix_mode(GL_MODELVIEW);
        self.gl.gl_mut().load_matrix_f(&view.world.model_matrix);
    }

    fn render_software_gamma_pass(&mut self) {
        let Some((state_bits, channel)) = software_gamma_overlay_params(self.software_gamma) else {
            return;
        };
        let width = self.gl_config.vid_width;
        let height = self.gl_config.vid_height;
        if width <= 0 || height <= 0 {
            return;
        }
        let w = i32_to_f32(width);
        let h = i32_to_f32(height);
        self.gl.set_2d_view(width, height);
        let xyz = [[0.0, 0.0, 0.0], [w, 0.0, 0.0], [w, h, 0.0], [0.0, h, 0.0]];
        let uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let c = float_color_to_u8(channel);
        let colors = [[c, c, c, 255]; 4];
        let indices = [3_u32, 0, 2, 2, 0, 1];
        self.gl.draw_single_stage(
            state_bits,
            CullType::TwoSided,
            self.white_tex_id,
            &xyz,
            &uv,
            &colors,
            &indices,
        );
    }

    fn collect_entity_shadow_casters(
        &self,
        entity_lights: &HashMap<usize, LightSample>,
    ) -> Vec<EntityShadowCaster> {
        let mut casters = Vec::new();
        for (&ent_idx, ent_light) in entity_lights {
            let Some(&ent) = self.scene.entities.get(ent_idx) else {
                continue;
            };
            if ent.re_type != RefEntityType::Model || (ent.renderfx & RF_DEPTHHACK) != 0 {
                continue;
            }
            let Some(model_idx) = handle_to_zero_index(ent.h_model) else {
                continue;
            };
            let Some(RegisteredModel::Md3 { model, .. }) = self.models.get(model_idx) else {
                continue;
            };
            let (mins, maxs) = model.model_bounds(ent.frame);
            let span = vector_subtract(&maxs, &mins);
            let radius = (vector_length(&span) * 0.5).clamp(8.0, 128.0);
            casters.push(EntityShadowCaster {
                origin: ent.origin,
                radius,
                light_dir: ent_light.light_dir,
            });
        }
        casters
    }

    fn grade_tess_stage_for_gl2(
        &mut self,
        kind: StageLightingKind,
        fog: StageFogMode,
        view_org: [f32; 3],
        entity_light: &LightSample,
    ) {
        if !self.gl2.is_gl2_active() {
            return;
        }
        let (light_dir, light_color) = match kind {
            StageLightingKind::EntityLit => (
                entity_light.light_dir,
                [
                    (entity_light.directed_light[0] / 255.0).clamp(0.0, 2.0),
                    (entity_light.directed_light[1] / 255.0).clamp(0.0, 2.0),
                    (entity_light.directed_light[2] / 255.0).clamp(0.0, 2.0),
                ],
            ),
            StageLightingKind::WorldLightmapped | StageLightingKind::GenericUnlit => {
                (self.gl2.sun_direction(), [1.0, 0.98, 0.95])
            }
        };
        self.gl2.grade_stage_colors(
            kind,
            fog,
            &self.tess.xyz,
            &self.tess.normal,
            view_org,
            light_dir,
            light_color,
            &mut self.tess.stage_colors,
        );
    }

    fn render_stencil_shadow_surface(&mut self, entity_light: &LightSample) -> bool {
        let light_dir = normalize_shadow_light_dir(entity_light.light_dir);
        let pass = StencilShadowPass::build_u32(&self.tess.xyz, &self.tess.indices, light_dir);
        if !pass.execute(&mut self.gl, self.white_tex_id, self.gl_config.stencil_bits) {
            return false;
        }
        self.stats.stencil_shadow_volumes_drawn =
            self.stats.stencil_shadow_volumes_drawn.saturating_add(1);
        self.stats.stages_drawn = self.stats.stages_drawn.saturating_add(2);
        self.stats.triangles_drawn = self
            .stats
            .triangles_drawn
            .saturating_add(pass.front_pass.triangle_count().saturating_mul(2));
        true
    }

    fn render_projection_shadow_surface(&mut self, ent_num: usize, entity_light: &LightSample) {
        let Some(&ent) = self.scene.entities.get(ent_num) else {
            return;
        };
        let light_dir = normalize_shadow_light_dir(entity_light.light_dir);
        let pass = ProjectionShadowPass::from_tess(
            &self.tess,
            light_dir,
            ent.axis,
            ent.origin,
            ent.shadow_plane,
        );
        if pass.execute(&mut self.gl, self.white_tex_id) {
            self.stats.stages_drawn = self.stats.stages_drawn.saturating_add(1);
            self.stats.triangles_drawn = self
                .stats
                .triangles_drawn
                .saturating_add(pass.triangle_count());
        }
    }

    fn push_world_visible_surf(
        &self,
        world: &RenderWorld,
        vis: VisibleSurface,
        draw_surfs: &mut Vec<DrawSurf>,
        dlight_bits: &mut HashMap<(usize, usize), u32>,
        sky_shader: &mut Option<QHandle>,
        portal_plane: &mut Option<([f32; 3], f32)>,
    ) {
        let Some(surf) = world.surfaces().get(vis.surface_index) else {
            return;
        };
        let handle = surf.shader_handle();
        let shader = self.resolve_shader_by_handle(handle);
        if (shader.surface_flags & SURF_NODRAW) != 0 || shader.name.eq_ignore_ascii_case("noshader")
        {
            return;
        }
        if shader.is_sky {
            if sky_shader.is_none() {
                *sky_shader = Some(handle);
            }
            return;
        }
        if matches!(surf, WorldSurface::Flare { .. }) {
            return;
        }
        let sort_tier = sort_tier_from_f32(shader.sort);
        if sort_tier == DrawSurfKey::sort_tier(ShaderSort::Portal)
            && portal_plane.is_none()
            && let WorldSurface::Face {
                plane_normal,
                plane_dist,
                ..
            } = *surf
        {
            *portal_plane = Some((plane_normal, plane_dist));
        }

        if vis.dlight_bits != 0 {
            dlight_bits.insert((vis.entity_num, vis.surface_index), vis.dlight_bits);
        }
        let key = DrawSurfKey {
            sort: sort_tier,
            shader_index: usize_to_u16_sat(shader.sorted_index),
            entity_num: usize_to_u16_sat(vis.entity_num),
            fog_index: usize_to_u8_sat(surf.fog_index()),
            dlight_map: u8::from(vis.dlight_bits != 0),
        };
        draw_surfs.push(DrawSurf {
            key,
            shader_handle: handle,
            kind: DrawSurfKind::WorldSurface(vis.surface_index),
        });
    }

    #[expect(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "entity surface collection dispatches all RefEntityType variants into scene draw lists and lighting cache"
    )]
    fn collect_entity_draw_surfs(
        &mut self,
        ent_idx: usize,
        ent: &RefEntity,
        view: &ViewParms,
        rdflags: i32,
        world_dlights: &[DLight],
        draw_surfs: &mut Vec<DrawSurf>,
        dlight_bits: &mut HashMap<(usize, usize), u32>,
        entity_lights: &mut HashMap<usize, LightSample>,
    ) {
        match ent.re_type {
            RefEntityType::Model => {
                let Some(model_idx) = handle_to_zero_index(ent.h_model) else {
                    return;
                };
                let Some(model_kind) = self.models.get(model_idx).cloned() else {
                    return;
                };
                match model_kind {
                    RegisteredModel::Brush(bmodel_idx) => {
                        let Some(world) = &self.world else {
                            return;
                        };
                        let mut local_dlights = world_dlights.to_vec();
                        transform_dlights(&mut local_dlights, ent.origin, &ent.axis);
                        let visible =
                            world.collect_brush_model_surfaces(bmodel_idx, ent_idx, &local_dlights);
                        for vis in visible {
                            let Some(surf) = world.surfaces().get(vis.surface_index) else {
                                continue;
                            };
                            let handle = if ent.custom_shader.is_valid() {
                                ent.custom_shader
                            } else {
                                surf.shader_handle()
                            };
                            let shader = self.resolve_shader_by_handle(handle);
                            if (shader.surface_flags & SURF_NODRAW) != 0 {
                                continue;
                            }
                            if vis.dlight_bits != 0 {
                                dlight_bits.insert((ent_idx, vis.surface_index), vis.dlight_bits);
                            }
                            let key = DrawSurfKey {
                                sort: sort_tier_from_f32(shader.sort),
                                shader_index: usize_to_u16_sat(shader.sorted_index),
                                entity_num: usize_to_u16_sat(ent_idx),
                                fog_index: usize_to_u8_sat(surf.fog_index()),
                                dlight_map: u8::from(vis.dlight_bits != 0),
                            };
                            draw_surfs.push(DrawSurf {
                                key,
                                shader_handle: handle,
                                kind: DrawSurfKind::BrushModelSurface {
                                    model_index: bmodel_idx,
                                    surface_index: vis.surface_index,
                                },
                            });
                        }
                    }
                    RegisteredModel::Md3 {
                        model,
                        surface_shaders,
                    } => {
                        if (ent.renderfx & RF_DEPTHHACK) == 0 {
                            let (mins, maxs) = model.model_bounds(ent.frame);
                            let mut ent_view = *view;
                            ent_view.or = rotate_for_entity(ent.origin, ent.axis, view);
                            if cull_local_box(&ent_view, [mins, maxs]) == CullResult::Out {
                                return;
                            }
                        }

                        let light_grid = self.world.as_ref().and_then(RenderWorld::light_grid);
                        let lighting_params = LightingParams::default();
                        let ent_light = light::setup_entity_lighting(
                            ent,
                            rdflags,
                            light_grid,
                            world_dlights,
                            &lighting_params,
                        );
                        entity_lights.insert(ent_idx, ent_light);

                        let skin = handle_to_zero_index(ent.custom_skin)
                            .and_then(|idx| self.skins.get(idx))
                            .cloned();

                        let personal_model =
                            !view.is_portal && (ent.renderfx & RF_THIRD_PERSON) != 0;
                        let perspective = if personal_model {
                            EntityPerspective::Personal
                        } else {
                            EntityPerspective::World
                        };
                        let shadow_shader_handle = STENCIL_SHADOW_SHADER_HANDLE;
                        let shadow_shader_sorted = usize_to_u16_sat(
                            self.resolve_shader_by_handle(shadow_shader_handle)
                                .sorted_index,
                        );

                        for (surf_idx, surf) in model.surfaces.iter().enumerate() {
                            let shader_handle = if ent.custom_shader.is_valid() {
                                ent.custom_shader
                            } else if let Some(skin_shader) = skin
                                .as_ref()
                                .and_then(|sk| sk.shader_for_surface(&surf.name))
                            {
                                self.register_shader_internal(
                                    skin_shader,
                                    LIGHTMAP_NONE,
                                    MipMode::MipMap,
                                )
                            } else {
                                surface_shaders
                                    .get(surf_idx)
                                    .copied()
                                    .unwrap_or(QHandle::INVALID)
                            };
                            let shader = self.resolve_shader_by_handle(shader_handle);
                            if (shader.surface_flags & SURF_NODRAW) != 0 {
                                continue;
                            }
                            let surf_sort_tier = sort_tier_from_f32(shader.sort);
                            let surf_sort =
                                if surf_sort_tier == DrawSurfKey::sort_tier(ShaderSort::Opaque) {
                                    ShaderSort::Opaque
                                } else {
                                    ShaderSort::Blend0
                                };
                            if self
                                .shadow_mode
                                .to_effects_mode()
                                .should_cast_entity_shadow(ent, 0, surf_sort, perspective)
                                && let Some((shadow_sort, shadow_kind)) = match self.shadow_mode {
                                    ShadowRenderMode::Stencil => Some((
                                        DrawSurfKey::sort_tier(ShaderSort::StencilShadow),
                                        DrawSurfKind::StencilShadowMd3 {
                                            model_handle: ent.h_model,
                                            surface_index: surf_idx,
                                        },
                                    )),
                                    ShadowRenderMode::Projected => Some((
                                        DrawSurfKey::sort_tier(ShaderSort::Decal),
                                        DrawSurfKind::ProjectionShadowMd3 {
                                            model_handle: ent.h_model,
                                            surface_index: surf_idx,
                                        },
                                    )),
                                    ShadowRenderMode::Off => None,
                                }
                            {
                                draw_surfs.push(DrawSurf {
                                    key: DrawSurfKey {
                                        sort: shadow_sort,
                                        shader_index: shadow_shader_sorted,
                                        entity_num: usize_to_u16_sat(ent_idx),
                                        fog_index: 0,
                                        dlight_map: 0,
                                    },
                                    shader_handle: shadow_shader_handle,
                                    kind: shadow_kind,
                                });
                            }
                            if personal_model {
                                continue;
                            }
                            let key = DrawSurfKey {
                                sort: surf_sort_tier,
                                shader_index: usize_to_u16_sat(shader.sorted_index),
                                entity_num: usize_to_u16_sat(ent_idx),
                                fog_index: 0,
                                dlight_map: 0,
                            };
                            draw_surfs.push(DrawSurf {
                                key,
                                shader_handle,
                                kind: DrawSurfKind::Md3Surface {
                                    model_handle: ent.h_model,
                                    surface_index: surf_idx,
                                },
                            });
                        }
                    }
                    RegisteredModel::Iqm(_) => {}
                }
            }
            RefEntityType::Sprite => {
                self.push_fx_entity(ent_idx, ent, DrawSurfKind::Sprite, draw_surfs);
            }
            RefEntityType::Beam => {
                self.push_fx_entity(ent_idx, ent, DrawSurfKind::Beam, draw_surfs);
            }
            RefEntityType::RailCore => {
                self.push_fx_entity(ent_idx, ent, DrawSurfKind::RailCore, draw_surfs);
            }
            RefEntityType::RailRings => {
                self.push_fx_entity(ent_idx, ent, DrawSurfKind::RailRings, draw_surfs);
            }
            RefEntityType::Lightning => {
                self.push_fx_entity(ent_idx, ent, DrawSurfKind::Lightning, draw_surfs);
            }
            RefEntityType::Poly | RefEntityType::PortalSurface => {}
        }
    }

    fn push_fx_entity(
        &self,
        ent_idx: usize,
        ent: &RefEntity,
        kind: DrawSurfKind,
        draw_surfs: &mut Vec<DrawSurf>,
    ) {
        if !ent.custom_shader.is_valid() {
            return;
        }
        let shader = self.resolve_shader_by_handle(ent.custom_shader);
        let key = DrawSurfKey {
            sort: sort_tier_from_f32(shader.sort),
            shader_index: usize_to_u16_sat(shader.sorted_index),
            entity_num: usize_to_u16_sat(ent_idx),
            fog_index: 0,
            dlight_map: 0,
        };
        draw_surfs.push(DrawSurf {
            key,
            shader_handle: ent.custom_shader,
            kind,
        });
    }

    #[expect(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "geometry tessellation dispatches every DrawSurfKind variant into ShaderCommands"
    )]
    fn prepare_surface_geometry(
        &mut self,
        ds: &DrawSurf,
        shader: &Shader,
        time_ms: i32,
        view_org: [f32; 3],
        view_axis: [[f32; 3]; 3],
        dlight_bits: u32,
        entity_lights: &HashMap<usize, LightSample>,
    ) -> (i32, [u8; 4], [f32; 2], LightSample) {
        self.tess.clear();
        let ent_num = usize::from(ds.key.entity_num);
        let ent = if ent_num == REFENTITYNUM_WORLD {
            None
        } else {
            self.scene.entities.get(ent_num).copied()
        };
        let ent_shader_time = ent.map_or(0.0_f64, |e| f64::from(e.shader_time));
        self.tess.shader_time = f64::from(time_ms) * 0.001 - ent_shader_time - shader.time_offset;
        self.tess.fog_num = usize::from(ds.key.fog_index);
        self.tess.dlight_bits = dlight_bits;
        let entity_rgba = ent.map_or([255, 255, 255, 255], |e| e.shader_rgba);
        let entity_tc = ent.map_or([0.0, 0.0], |e| e.shader_tex_coord);
        let entity_light = entity_lights.get(&ent_num).copied().unwrap_or_default();
        let mut lightmap_index = LIGHTMAP_NONE;

        match ds.kind {
            DrawSurfKind::WorldSurface(surf_idx)
            | DrawSurfKind::BrushModelSurface {
                surface_index: surf_idx,
                ..
            } => {
                if let Some(world) = &self.world
                    && let Some(surf) = world.surfaces().get(surf_idx)
                {
                    match surf {
                        WorldSurface::Face {
                            verts,
                            indices,
                            lightmap_index: lm,
                            ..
                        }
                        | WorldSurface::Triangles {
                            verts,
                            indices,
                            lightmap_index: lm,
                            ..
                        } => {
                            lightmap_index = *lm;
                            self.tess.add_draw_verts(verts, indices);
                        }
                        WorldSurface::Grid {
                            mesh,
                            lightmap_index: lm,
                            ..
                        } => {
                            lightmap_index = *lm;
                            let lod_error = lod_error_for_volume(
                                mesh.lod_origin,
                                mesh.lod_radius,
                                view_org,
                                view_axis[0],
                                self.lod_curve_error,
                            );
                            self.tess.add_grid_mesh(mesh, lod_error);
                        }
                        WorldSurface::Flare { .. } => {}
                    }
                }
            }
            DrawSurfKind::Md3Surface {
                model_handle,
                surface_index,
            }
            | DrawSurfKind::StencilShadowMd3 {
                model_handle,
                surface_index,
            }
            | DrawSurfKind::ProjectionShadowMd3 {
                model_handle,
                surface_index,
            } => {
                if let (Some(e), Some(model_idx)) = (ent, handle_to_zero_index(model_handle))
                    && let Some(RegisteredModel::Md3 { model, .. }) = self.models.get(model_idx)
                    && let Some(surf) = model.surfaces.get(surface_index)
                {
                    let num_frames = model.frames.len().max(1);
                    let cur_frame =
                        resolve_frame_index(e.frame, num_frames, e.renderfx).unwrap_or(0);
                    let old_frame = resolve_frame_index(e.oldframe, num_frames, e.renderfx)
                        .unwrap_or(cur_frame);
                    let cur_frame_i32 = i32::try_from(cur_frame).unwrap_or(0);
                    let old_frame_i32 = i32::try_from(old_frame).unwrap_or(cur_frame_i32);
                    self.tess
                        .add_md3_surface(surf, cur_frame_i32, old_frame_i32, e.backlerp);
                }
            }
            DrawSurfKind::Poly(poly_idx) => {
                if let Some(poly) = self.scene.polys.get(poly_idx) {
                    self.tess.add_poly(&poly.verts);
                }
            }
            DrawSurfKind::Sprite => {
                if let Some(e) = ent {
                    self.tess
                        .add_sprite(e.origin, e.radius, e.rotation, view_axis, e.shader_rgba);
                }
            }
            DrawSurfKind::Beam => {
                if let Some(e) = ent {
                    self.tess.add_beam(
                        e.origin,
                        e.oldorigin,
                        e.radius.max(4.0),
                        view_org,
                        e.shader_rgba,
                    );
                }
            }
            DrawSurfKind::RailCore => {
                if let Some(e) = ent {
                    self.tess.add_rail_core(
                        e.origin,
                        e.oldorigin,
                        view_org,
                        e.radius.max(4.0),
                        e.shader_rgba,
                    );
                }
            }
            DrawSurfKind::RailRings => {
                if let Some(e) = ent {
                    self.tess.add_rail_rings(
                        e.origin,
                        e.oldorigin,
                        e.radius.max(8.0),
                        e.shader_rgba,
                    );
                }
            }
            DrawSurfKind::Lightning => {
                if let Some(e) = ent {
                    self.tess
                        .add_lightning(e.origin, e.oldorigin, view_org, e.shader_rgba);
                }
            }
            DrawSurfKind::Flare(_) => {}
        }

        if !shader.deforms.is_empty() && !self.tess.xyz.is_empty() {
            self.tess.apply_deforms(
                &shader.deforms,
                &self.wave_tables,
                &self.noise,
                view_org,
                view_axis,
            );
        }

        (lightmap_index, entity_rgba, entity_tc, entity_light)
    }

    #[expect(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "stage iterator mirrors RB_IterateStagesGeneric with multitexture collapse, dlight, and volumetric fog passes"
    )]
    fn render_tess_stages(
        &mut self,
        shader: &Shader,
        lightmap_index: i32,
        fog_index: usize,
        view_org: [f32; 3],
        view_axis: [[f32; 3]; 3],
        entity_rgba: [u8; 4],
        entity_tc: [f32; 2],
        entity_light: &LightSample,
        dlights: &[DLight],
    ) {
        let fog_factors = if fog_index > 0 {
            self.compute_fog_factors_for_tess(fog_index, view_org, view_axis[0])
        } else {
            None
        };
        let (stage_mip, stage_picmip) = shader_texture_policies(shader);

        let stages = &shader.stages;
        let mut stage_idx = 0_usize;
        while stage_idx < stages.len() {
            let stage = &stages[stage_idx];
            if !stage.active {
                stage_idx += 1;
                continue;
            }

            // Collapse adjacent opaque diffuse + lightmap filter pairs into one multitexture pass
            // (or single vertex-lit pass when `r_vertexLight` is active).
            if let Some((diffuse_stage, lm_stage)) =
                can_collapse_multitexture(stages, stage_idx, lightmap_index)
            {
                let tex0 = self.resolve_bundle_texture_id(
                    &diffuse_stage.bundle[0],
                    lightmap_index,
                    self.tess.shader_time,
                    stage_mip,
                    stage_picmip,
                );
                self.tess.evaluate_stage(
                    diffuse_stage,
                    &self.wave_tables,
                    &self.noise,
                    view_org,
                    entity_rgba,
                    entity_tc,
                    entity_light,
                );
                let state_bits = stage.state_bits;
                let _ = lm_stage;
                let fog_mode = if fog_index > 0 {
                    StageFogMode::Fogged
                } else {
                    StageFogMode::None
                };
                if self.vertex_light.is_vertex() {
                    self.tess.stage_colors.clone_from(&self.tess.vertex_colors);
                    self.grade_tess_stage_for_gl2(
                        StageLightingKind::WorldLightmapped,
                        fog_mode,
                        view_org,
                        entity_light,
                    );
                    self.gl.draw_single_stage(
                        state_bits,
                        shader.cull_type,
                        tex0,
                        &self.tess.xyz,
                        &self.tess.stage_tex_coords,
                        &self.tess.stage_colors,
                        &self.tess.indices,
                    );
                } else {
                    self.grade_tess_stage_for_gl2(
                        StageLightingKind::WorldLightmapped,
                        fog_mode,
                        view_org,
                        entity_light,
                    );
                    let tex1 = self.lightmap_tex_id(lightmap_index);
                    self.gl.draw_multitexture_stage(
                        state_bits,
                        shader.cull_type,
                        tex0,
                        tex1,
                        self.overbright_bits,
                        &self.tess.xyz,
                        &self.tess.stage_tex_coords,
                        &self.tess.lightmap_coords,
                        &self.tess.stage_colors,
                        &self.tess.indices,
                    );
                }
                self.stats.stages_drawn = self.stats.stages_drawn.saturating_add(1);
                self.stats.triangles_drawn = self
                    .stats
                    .triangles_drawn
                    .saturating_add(self.tess.indices.len() / 3);
                stage_idx += 2;
                continue;
            }

            if self.vertex_light.is_vertex() && lightmap_index >= 0 && stage.bundle[0].is_lightmap {
                stage_idx += 1;
                continue;
            }

            let tex_id = self.resolve_bundle_texture_id(
                &stage.bundle[0],
                lightmap_index,
                self.tess.shader_time,
                stage_mip,
                stage_picmip,
            );
            self.tess.evaluate_stage(
                stage,
                &self.wave_tables,
                &self.noise,
                view_org,
                entity_rgba,
                entity_tc,
                entity_light,
            );
            if stage.alpha_gen == AlphaGen::Portal {
                self.tess.calc_portal_alpha(view_org, shader.portal_range);
            }
            if let Some(factors) = fog_factors.as_deref() {
                match stage.adjust_colors_for_fog {
                    Acff::None => {}
                    Acff::ModulateRgb => {
                        calc_modulate_colors_by_fog(factors, &mut self.tess.stage_colors);
                    }
                    Acff::ModulateAlpha => {
                        calc_modulate_alphas_by_fog(factors, &mut self.tess.stage_colors);
                    }
                    Acff::ModulateRgba => {
                        calc_modulate_rgbas_by_fog(factors, &mut self.tess.stage_colors);
                    }
                }
            }

            let gl2_stage_kind =
                if (stage.state_bits & (GLS_SRCBLEND_BITS | GLS_DSTBLEND_BITS)) != 0 {
                    StageLightingKind::GenericUnlit
                } else if lightmap_index >= 0 {
                    StageLightingKind::WorldLightmapped
                } else if matches!(stage.rgb_gen, RgbGen::LightingDiffuse) {
                    StageLightingKind::EntityLit
                } else {
                    StageLightingKind::GenericUnlit
                };
            let fog_mode = if fog_index > 0 {
                StageFogMode::Fogged
            } else {
                StageFogMode::None
            };
            self.grade_tess_stage_for_gl2(gl2_stage_kind, fog_mode, view_org, entity_light);

            self.gl.draw_single_stage(
                stage.state_bits,
                shader.cull_type,
                tex_id,
                &self.tess.xyz,
                &self.tess.stage_tex_coords,
                &self.tess.stage_colors,
                &self.tess.indices,
            );
            self.stats.stages_drawn = self.stats.stages_drawn.saturating_add(1);
            self.stats.triangles_drawn = self
                .stats
                .triangles_drawn
                .saturating_add(self.tess.indices.len() / 3);
            stage_idx += 1;
        }

        // Dynamic light projection pass (`ProjectDlightTexture` in `code/renderergl1/tr_shade.c`).
        if self.dynamic_lights.is_enabled()
            && self.tess.dlight_bits != 0
            && shader.sort <= ShaderSort::Opaque.as_f32()
            && (shader.surface_flags & (SURF_NODLIGHT | SURF_SKY)) == 0
            && !shader.stages.is_empty()
        {
            for (dl_idx, dlight) in dlights.iter().enumerate() {
                if dl_idx >= MAX_DLIGHTS {
                    break;
                }
                if (self.tess.dlight_bits & (1_u32 << dl_idx)) == 0 {
                    continue;
                }
                let (dl_uv, dl_colors, dl_indices) = self
                    .tess
                    .compute_dlight_pass_with_mode(dlight, DlightBackfaceMode::Cull);
                if dl_indices.is_empty() {
                    continue;
                }
                let blend_mode = if self.scene.lights.get(dl_idx).is_some_and(|l| l.additive) {
                    DlightBlendMode::Additive
                } else {
                    DlightBlendMode::Modulate
                };
                let state_bits = dlight_pass_state_bits(blend_mode);
                self.gl.draw_single_stage(
                    state_bits,
                    shader.cull_type,
                    self.dlight_tex_id,
                    &self.tess.xyz,
                    &dl_uv,
                    &dl_colors,
                    &dl_indices,
                );
                self.stats.stages_drawn = self.stats.stages_drawn.saturating_add(1);
                self.stats.triangles_drawn = self
                    .stats
                    .triangles_drawn
                    .saturating_add(dl_indices.len() / 3);
            }
        }

        // Volumetric fog pass (`RB_FogPass`).
        let fog_pass = effective_fog_pass(shader);
        if fog_index > 0
            && fog_pass != FogPass::None
            && let Some((fog_uv, fog_color)) =
                self.compute_fog_pass_arrays(fog_index, view_org, view_axis[0])
        {
            let fog_colors = vec![fog_color; self.tess.xyz.len()];
            let depth_bit = if fog_pass == FogPass::Equal {
                GLS_DEPTHFUNC_EQUAL
            } else {
                0
            };
            let state_bits = GLS_SRCBLEND_SRC_ALPHA | GLS_DSTBLEND_ONE_MINUS_SRC_ALPHA | depth_bit;
            self.gl.draw_single_stage(
                state_bits,
                shader.cull_type,
                self.fog_tex_id,
                &self.tess.xyz,
                &fog_uv,
                &fog_colors,
                &self.tess.indices,
            );
            self.stats.stages_drawn = self.stats.stages_drawn.saturating_add(1);
            self.stats.triangles_drawn = self
                .stats
                .triangles_drawn
                .saturating_add(self.tess.indices.len() / 3);
        }
    }

    fn compute_fog_pass_arrays(
        &self,
        fog_index: usize,
        view_org: [f32; 3],
        view_forward: [f32; 3],
    ) -> Option<(Vec<[f32; 2]>, [u8; 4])> {
        let world = self.world.as_ref()?;
        let fog = world.fogs().get(fog_index)?;
        let inside = point_inside_bounds(view_org, fog.bounds);
        let eye_pos = if inside {
            FogEyePosition::Inside
        } else {
            FogEyePosition::Outside
        };
        let uv = self.tess.compute_fog_pass(
            fog.surface_plane,
            fog.tc_scale,
            view_org,
            view_forward,
            eye_pos,
        );
        let color = [
            float_color_to_u8(fog.color[0]),
            float_color_to_u8(fog.color[1]),
            float_color_to_u8(fog.color[2]),
            255,
        ];
        Some((uv, color))
    }

    fn compute_fog_factors_for_tess(
        &self,
        fog_index: usize,
        view_org: [f32; 3],
        view_forward: [f32; 3],
    ) -> Option<Vec<f32>> {
        let (uv, _) = self.compute_fog_pass_arrays(fog_index, view_org, view_forward)?;
        let factors = uv
            .into_iter()
            .map(|[s, t]| {
                let f = (s.clamp(0.0, 1.0) * t.clamp(0.0, 1.0)).clamp(0.0, 1.0);
                1.0 - f
            })
            .collect();
        Some(factors)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "skybox cube pass and subdivided cloud dome stage pass share viewer-centered sky setup"
    )]
    fn render_sky(&mut self, sky_handle: QHandle, view: &ViewParms, time_ms: i32) {
        let shader = self.resolve_shader_arc(sky_handle);
        let box_size = (view.z_far / 1.75).max(512.0);

        // Build viewer-centered sky modelview matrix (rotation only, zero translation).
        let mut sky_view = *view;
        sky_view.or.origin = [0.0, 0.0, 0.0];
        rotate_for_viewer(&mut sky_view);
        self.gl.gl_mut().load_matrix_f(&sky_view.world.model_matrix);

        // 1. Draw outer skybox cube faces (`DrawSkyBox`).
        let faces = SkyBoxFace::build_all(box_size);
        let white_colors = [[255_u8, 255, 255, 255]; 4];
        let quad_indices = [0_u32, 1, 2, 0, 2, 3];
        for face in &faces {
            let Some(tex_name) = shader.sky.outerbox[face.tex_index].as_deref() else {
                continue;
            };
            let tex_id = self.resolve_texture_id(
                tex_name,
                MipmapFilter::NoMipmap,
                TextureWrapMode::ClampToEdge,
                PicmipPolicy::Skip,
            );
            let xyz = [
                face.corners[0].xyz,
                face.corners[1].xyz,
                face.corners[2].xyz,
                face.corners[3].xyz,
            ];
            let uv = [
                face.corners[0].st,
                face.corners[1].st,
                face.corners[2].st,
                face.corners[3].st,
            ];
            self.gl.draw_single_stage(
                GLS_DEPTHTEST_DISABLE,
                CullType::TwoSided,
                tex_id,
                &xyz,
                &uv,
                &white_colors,
                &quad_indices,
            );
            self.stats.stages_drawn = self.stats.stages_drawn.saturating_add(1);
            self.stats.triangles_drawn = self.stats.triangles_drawn.saturating_add(2);
        }

        // 2. Draw scrolling cloud dome stages (`FillCloudBox` + `RB_IterateStagesGeneric`).
        if !shader.stages.is_empty() {
            let cloud_height = if shader.sky.cloud_height > 0.0 {
                shader.sky.cloud_height
            } else {
                512.0
            };
            let cloud_mesh = SkyCloudMesh::build_cloud_mesh(
                cloud_height,
                box_size,
                [-1.0; 6],
                [1.0; 6],
                [-1.0; 6],
                [1.0; 6],
            );
            if !cloud_mesh.vertices.is_empty() && !cloud_mesh.indices.is_empty() {
                self.tess.clear();
                self.tess.shader_time = f64::from(time_ms) * 0.001 - shader.time_offset;
                for v in &cloud_mesh.vertices {
                    self.tess.xyz.push(v.xyz);
                    self.tess.normal.push([0.0, 0.0, -1.0]);
                    self.tess.tex_coords.push(v.st);
                    self.tess.lightmap_coords.push(v.st);
                    self.tess.vertex_colors.push([255, 255, 255, 255]);
                }
                self.tess.indices.extend_from_slice(&cloud_mesh.indices);

                let default_light = LightSample::default();
                for stage in &shader.stages {
                    if !stage.active {
                        continue;
                    }
                    let (sky_mip, sky_picmip) = shader_texture_policies(&shader);
                    let tex_id = self.resolve_bundle_texture_id(
                        &stage.bundle[0],
                        LIGHTMAP_NONE,
                        self.tess.shader_time,
                        sky_mip,
                        sky_picmip,
                    );
                    self.tess.evaluate_stage(
                        stage,
                        &self.wave_tables,
                        &self.noise,
                        [0.0; 3],
                        [255, 255, 255, 255],
                        [0.0, 0.0],
                        &default_light,
                    );
                    let state_bits =
                        (stage.state_bits | GLS_DEPTHTEST_DISABLE) & !GLS_DEPTHMASK_TRUE;
                    self.gl.draw_single_stage(
                        state_bits,
                        CullType::TwoSided,
                        tex_id,
                        &self.tess.xyz,
                        &self.tess.stage_tex_coords,
                        &self.tess.stage_colors,
                        &self.tess.indices,
                    );
                    self.stats.stages_drawn = self.stats.stages_drawn.saturating_add(1);
                    self.stats.triangles_drawn = self
                        .stats
                        .triangles_drawn
                        .saturating_add(self.tess.indices.len() / 3);
                }
            }
        }
    }

    fn register_shader_internal(
        &mut self,
        name: &str,
        lightmap_index: i32,
        mip_mode: MipMode,
    ) -> QHandle {
        if name.is_empty() {
            return QHandle::INVALID;
        }
        let assets = self.assets.as_ref();
        let idx = self
            .shaders
            .find_shader_with_images(name, lightmap_index, mip_mode, |img| {
                assets.has_texture(img)
            });
        i32::try_from(idx).map_or(QHandle::INVALID, QHandle::new)
    }
}

impl<G: GlApi> RefExport for Q3Renderer<G> {
    fn begin_registration(&mut self) -> GlConfig {
        self.scene.clear_scene();
        let _ = self.scene.take_2d_cmds();
        self.gl_config.clone()
    }

    fn register_model(&mut self, name: &str) -> QHandle {
        if name.is_empty() {
            return QHandle::INVALID;
        }
        let key = normalize_asset_path(name);
        if let Some(&existing) = self.model_by_name.get(&key) {
            return existing;
        }

        // Inline brush submodel (`*1`, `*2`, ...).
        if let Some(rest) = name.strip_prefix('*')
            && let Ok(bmodel_idx) = rest.parse::<usize>()
        {
            return self.push_model_entry(name, RegisteredModel::Brush(bmodel_idx));
        }

        let Some(bytes) = self.assets.read_file(name) else {
            return QHandle::INVALID;
        };

        if has_extension_ignore_case(&key, "iqm") {
            let Ok(iqm) = IqmModel::parse(&bytes) else {
                return QHandle::INVALID;
            };
            return self.push_model_entry(name, RegisteredModel::Iqm(iqm));
        }

        let Ok(md3) = Md3Model::parse(&bytes) else {
            return QHandle::INVALID;
        };
        let mut surface_shaders = Vec::with_capacity(md3.surfaces.len());
        for surf in &md3.surfaces {
            let shader_name = surf.shaders.first().map_or("", |s| s.name.as_str());
            let handle = if shader_name.is_empty() {
                QHandle::INVALID
            } else {
                self.register_shader_internal(shader_name, LIGHTMAP_NONE, MipMode::MipMap)
            };
            surface_shaders.push(handle);
        }
        self.push_model_entry(
            name,
            RegisteredModel::Md3 {
                model: md3,
                surface_shaders,
            },
        )
    }

    fn register_skin(&mut self, name: &str) -> QHandle {
        if name.is_empty() {
            return QHandle::INVALID;
        }
        let key = normalize_asset_path(name);
        if let Some(&existing) = self.skin_by_name.get(&key) {
            return existing;
        }
        let Some(bytes) = self.assets.read_file(name) else {
            return QHandle::INVALID;
        };
        let text = String::from_utf8_lossy(&bytes);
        let skin = Skin::parse(&text);
        self.skins.push(skin);
        let handle = i32::try_from(self.skins.len()).map_or(QHandle::INVALID, QHandle::new);
        self.skin_by_name.insert(key, handle);
        handle
    }

    fn register_shader(&mut self, name: &str) -> QHandle {
        self.register_shader_internal(name, LIGHTMAP_2D, MipMode::MipMap)
    }

    fn register_shader_no_mip(&mut self, name: &str) -> QHandle {
        self.register_shader_internal(name, LIGHTMAP_2D, MipMode::NoMipClamp)
    }

    fn load_world(&mut self, name: &str) {
        let bytes = self.assets.read_file(name).or_else(|| {
            let candidate = if has_extension_ignore_case(name, "bsp") {
                format!("maps/{name}")
            } else {
                format!("maps/{name}.bsp")
            };
            self.assets.read_file(&candidate)
        });
        if let Some(bsp_bytes) = bytes {
            let _ = self.load_world_bytes(&bsp_bytes);
        }
    }

    fn end_registration(&mut self) {}

    fn clear_scene(&mut self) {
        self.scene.clear_scene();
    }

    fn add_ref_entity_to_scene(&mut self, entity: &RefEntity) {
        self.scene.add_ref_entity(entity);
    }

    fn add_poly_to_scene(&mut self, shader: QHandle, verts: &[PolyVert]) {
        self.scene.add_poly(shader, verts);
    }

    fn light_for_point(&self, point: [f32; 3]) -> Option<EntityLight> {
        self.world.as_ref()?.light_for_point(point)
    }

    fn add_light_to_scene(&mut self, org: [f32; 3], intensity: f32, rgb: [f32; 3]) {
        self.scene.add_light(org, intensity, rgb);
    }

    fn add_additive_light_to_scene(&mut self, org: [f32; 3], intensity: f32, rgb: [f32; 3]) {
        self.scene.add_additive_light(org, intensity, rgb);
    }

    fn render_scene(&mut self, refdef: &RefDef) {
        // Flush any previously queued 2D commands first so 2D -> 3D -> 2D interleaving
        // (such as `ui.qvm` menu background + 3D `banner5` + console) preserves exact order.
        self.flush_2d();
        self.last_time_ms = refdef.time;
        self.video_maps.advance_all(&mut self.gl, refdef.time);

        let view = self.build_main_view_parms(refdef);
        let clear_mode = if (refdef.rdflags & RDF_NOWORLDMODEL) != 0 {
            ClearBehavior::DepthOnly
        } else if (refdef.rdflags & RDF_HYPERSPACE) != 0 {
            let c = f32::from(u8::try_from((refdef.time / 4) & 255).unwrap_or(0)) / 255.0;
            ClearBehavior::ColorAndDepth([c, c, c, 1.0])
        } else {
            ClearBehavior::ColorAndDepth([0.05, 0.05, 0.08, 1.0])
        };

        self.render_view(refdef, &view, None, clear_mode);
    }

    fn set_color(&mut self, rgba: Option<[f32; 4]>) {
        self.scene.push_2d(Draw2dCmd::SetColor(rgba));
    }

    fn draw_stretch_pic(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        s1: f32,
        t1: f32,
        s2: f32,
        t2: f32,
        shader: QHandle,
    ) {
        self.scene.push_2d(Draw2dCmd::StretchPic {
            x,
            y,
            w,
            h,
            s1,
            t1,
            s2,
            t2,
            shader,
        });
    }

    fn begin_frame(&mut self, _stereo_frame: StereoFrame) {
        self.frame_count = self.frame_count.saturating_add(1);
        self.stats = RenderFrameStats::default();
        self.gl.set_default_state();
        self.gl.clear_full_viewport(
            self.gl_config.vid_width,
            self.gl_config.vid_height,
            [0.0, 0.0, 0.0, 1.0],
        );
    }

    fn end_frame(&mut self) -> (i32, i32) {
        self.flush_2d();
        self.render_software_gamma_pass();
        self.flares.prune_stale(self.frame_count);
        (self.frame_count, self.last_time_ms)
    }

    fn mark_fragments(
        &self,
        points: &[[f32; 3]],
        projection: [f32; 3],
        max_points: usize,
        max_fragments: usize,
    ) -> (Vec<[f32; 3]>, Vec<MarkFragment>) {
        let Some(world) = &self.world else {
            return (Vec::new(), Vec::new());
        };
        let owned = collect_owned_mark_surfaces(world);
        let mark_surfaces: Vec<MarkSurface<'_>> =
            owned.iter().map(OwnedMarkData::as_mark_surface).collect();
        marks::mark_fragments(
            points,
            projection,
            &mark_surfaces,
            max_points,
            max_fragments,
        )
    }

    fn lerp_tag(
        &self,
        model: QHandle,
        start_frame: i32,
        end_frame: i32,
        frac: f32,
        tag_name: &str,
    ) -> Option<Orientation> {
        let idx = handle_to_zero_index(model)?;
        let RegisteredModel::Md3 { model: md3, .. } = self.models.get(idx)? else {
            return None;
        };
        md3.lerp_tag(start_frame, end_frame, frac, tag_name)
    }

    fn model_bounds(&self, model: QHandle) -> Option<([f32; 3], [f32; 3])> {
        let idx = handle_to_zero_index(model)?;
        match self.models.get(idx)? {
            RegisteredModel::Brush(bmodel_idx) => {
                let bmodel = self.world.as_ref()?.models().get(*bmodel_idx)?;
                Some((bmodel.bounds[0], bmodel.bounds[1]))
            }
            RegisteredModel::Md3 { model: md3, .. } => Some(md3.model_bounds(0)),
            RegisteredModel::Iqm(iqm) => bounds_from_points(&iqm.positions),
        }
    }

    fn remap_shader(&mut self, old_shader: &str, new_shader: &str, time_offset: &str) {
        let parsed_offset = time_offset.trim().parse::<f64>().ok();
        self.shaders
            .remap_shader(old_shader, new_shader, parsed_offset);
    }

    fn in_pvs(&self, p1: [f32; 3], p2: [f32; 3]) -> bool {
        self.world
            .as_ref()
            .is_some_and(|world| world.in_pvs(p1, p2))
    }
}

enum OwnedMarkData<'a> {
    Face {
        plane_normal: [f32; 3],
        plane_dist: f32,
        verts: Vec<[f32; 3]>,
        indices: &'a [u32],
    },
    Triangles {
        verts: Vec<MarkVert>,
        indices: &'a [u32],
    },
    Grid {
        width: usize,
        height: usize,
        verts: Vec<MarkVert>,
    },
}

impl OwnedMarkData<'_> {
    fn as_mark_surface(&self) -> MarkSurface<'_> {
        match self {
            Self::Face {
                plane_normal,
                plane_dist,
                verts,
                indices,
            } => MarkSurface::Face {
                plane_normal: *plane_normal,
                plane_dist: *plane_dist,
                verts,
                indices,
            },
            Self::Triangles { verts, indices } => MarkSurface::Triangles { verts, indices },
            Self::Grid {
                width,
                height,
                verts,
            } => MarkSurface::Grid {
                width: *width,
                height: *height,
                verts,
            },
        }
    }
}

fn collect_owned_mark_surfaces(world: &RenderWorld) -> Vec<OwnedMarkData<'_>> {
    let mut owned = Vec::with_capacity(world.surfaces().len());
    for surf in world.surfaces() {
        match surf {
            WorldSurface::Face {
                plane_normal,
                plane_dist,
                verts,
                indices,
                ..
            } => {
                owned.push(OwnedMarkData::Face {
                    plane_normal: *plane_normal,
                    plane_dist: *plane_dist,
                    verts: verts.iter().map(|v| v.xyz).collect(),
                    indices,
                });
            }
            WorldSurface::Triangles { verts, indices, .. } => {
                owned.push(OwnedMarkData::Triangles {
                    verts: verts
                        .iter()
                        .map(|v| MarkVert {
                            xyz: v.xyz,
                            normal: v.normal,
                        })
                        .collect(),
                    indices,
                });
            }
            WorldSurface::Grid { mesh, .. } => {
                owned.push(OwnedMarkData::Grid {
                    width: mesh.width,
                    height: mesh.height,
                    verts: mesh
                        .verts
                        .iter()
                        .map(|v| MarkVert {
                            xyz: v.xyz,
                            normal: v.normal,
                        })
                        .collect(),
                });
            }
            WorldSurface::Flare { .. } => {}
        }
    }
    owned
}

fn bounds_from_points(points: &[[f32; 3]]) -> Option<([f32; 3], [f32; 3])> {
    let &first = points.first()?;
    let mut mins = first;
    let mut maxs = first;
    for &p in &points[1..] {
        for i in 0..3 {
            mins[i] = mins[i].min(p[i]);
            maxs[i] = maxs[i].max(p[i]);
        }
    }
    Some((mins, maxs))
}

fn has_extension_ignore_case(path: &str, ext: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

fn handle_to_zero_index(handle: QHandle) -> Option<usize> {
    if !handle.is_valid() {
        return None;
    }
    usize::try_from(handle.raw()).ok()?.checked_sub(1)
}

fn normalize_asset_path(path: &str) -> String {
    path.replace('\\', "/").to_ascii_lowercase()
}

fn strip_image_extension(name: &str) -> &str {
    let lower = name.to_ascii_lowercase();
    for ext in Q3_IMAGE_EXTENSIONS {
        if lower.ends_with(ext) {
            return &name[..name.len() - ext.len()];
        }
    }
    name
}

fn normalize_texture_name(name: &str) -> String {
    normalize_asset_path(strip_image_extension(name))
}

fn select_bundle_image_name(bundle: &TextureBundle, shader_time: f64) -> &str {
    if bundle.image_names.is_empty() {
        return "";
    }
    if bundle.image_names.len() == 1 || bundle.image_animation_speed <= 0.0 {
        return bundle.image_names[0].as_str();
    }
    let idx = f64_to_usize_mod(
        shader_time * f64::from(bundle.image_animation_speed),
        bundle.image_names.len(),
    );
    bundle.image_names[idx].as_str()
}

/// Dynamic light pass blending mode (`dlight_t::additive` in `tr_shade.c`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DlightBlendMode {
    /// Standard `RE_AddLightToScene`: `GL_DST_COLOR + GL_ONE` (`dst * (1 + dlight)`).
    Modulate,
    /// Explicit `RE_AddAdditiveLightToScene`: `GL_ONE + GL_ONE`.
    Additive,
}

/// Authentic `ProjectDlightTexture` (`code/renderergl1/tr_shade.c:547-552`) blend state:
/// standard dynamic lights (`RE_AddLightToScene`, e.g. Quad Damage & weapon flashes)
/// modulate existing surface color via `GL_DST_COLOR + GL_ONE` (`dst * (1 + dlight)`),
/// while explicit additive lights (`RE_AddAdditiveLightToScene`) use `GL_ONE + GL_ONE`.
const fn dlight_pass_state_bits(mode: DlightBlendMode) -> u32 {
    match mode {
        DlightBlendMode::Additive => GLS_SRCBLEND_ONE | GLS_DSTBLEND_ONE | GLS_DEPTHFUNC_EQUAL,
        DlightBlendMode::Modulate => {
            GLS_SRCBLEND_DST_COLOR | GLS_DSTBLEND_ONE | GLS_DEPTHFUNC_EQUAL
        }
    }
}

fn is_filter_blend(state_bits: u32) -> bool {
    let src = state_bits & GLS_SRCBLEND_BITS;
    let dst = state_bits & GLS_DSTBLEND_BITS;
    (src == GLS_SRCBLEND_DST_COLOR && dst == GLS_DSTBLEND_ZERO)
        || (src == GLS_SRCBLEND_ZERO && dst == GLS_DSTBLEND_SRC_COLOR)
}

fn is_identity_rgb(rgb_gen: RgbGen) -> bool {
    matches!(
        rgb_gen,
        RgbGen::Identity | RgbGen::IdentityLighting | RgbGen::Bad
    )
}

fn can_collapse_multitexture(
    stages: &[ShaderStage],
    idx: usize,
    lightmap_index: i32,
) -> Option<(&ShaderStage, &ShaderStage)> {
    if lightmap_index < 0 || idx + 1 >= stages.len() {
        return None;
    }
    let s0 = &stages[idx];
    let s1 = &stages[idx + 1];
    if !s0.active || !s1.active {
        return None;
    }
    if (s0.state_bits & (GLS_SRCBLEND_BITS | GLS_DSTBLEND_BITS)) != 0 {
        return None;
    }
    if !is_filter_blend(s1.state_bits) {
        return None;
    }
    if !is_identity_rgb(s0.rgb_gen) || !is_identity_rgb(s1.rgb_gen) {
        return None;
    }
    if s0.adjust_colors_for_fog != Acff::None || s1.adjust_colors_for_fog != Acff::None {
        return None;
    }
    if s0.bundle[0].is_lightmap && !s1.bundle[0].is_lightmap {
        Some((s1, s0))
    } else if !s0.bundle[0].is_lightmap && s1.bundle[0].is_lightmap {
        Some((s0, s1))
    } else {
        None
    }
}

fn effective_fog_pass(shader: &Shader) -> FogPass {
    if shader.fog_pass != FogPass::None {
        return shader.fog_pass;
    }
    if shader.stages.is_empty() {
        if (shader.content_flags & CONTENTS_FOG) != 0 {
            return FogPass::Le;
        }
        return FogPass::None;
    }
    let writes_depth = shader
        .stages
        .iter()
        .any(|s| s.active && (s.state_bits & GLS_DEPTHMASK_TRUE) != 0);
    if writes_depth {
        FogPass::Equal
    } else if shader
        .stages
        .iter()
        .all(|s| s.adjust_colors_for_fog != Acff::None)
    {
        FogPass::None
    } else {
        FogPass::Le
    }
}

fn point_inside_bounds(pt: [f32; 3], bounds: [[f32; 3]; 2]) -> bool {
    pt[0] >= bounds[0][0]
        && pt[0] <= bounds[1][0]
        && pt[1] >= bounds[0][1]
        && pt[1] <= bounds[1][1]
        && pt[2] >= bounds[0][2]
        && pt[2] <= bounds[1][2]
}

fn compute_portal_clip_plane(
    portal_view: &ViewParms,
    surface_plane: ([f32; 3], f32),
    scene: &SceneState,
) -> [f64; 4] {
    if portal_view.is_mirror {
        let (n, d) = surface_plane;
        return [
            f64::from(n[0]),
            f64::from(n[1]),
            f64::from(n[2]),
            -f64::from(d),
        ];
    }
    // Remote portal camera: clip everything behind the portal camera plane facing `ent.axis[0]`.
    for ent in &scene.entities {
        if ent.re_type == RefEntityType::PortalSurface
            && vector_length(&vector_subtract(&ent.oldorigin, &portal_view.pvs_origin)) < 1.0
        {
            let n = ent.axis[0];
            let d = dot_product(&ent.oldorigin, &n);
            return [
                f64::from(n[0]),
                f64::from(n[1]),
                f64::from(n[2]),
                -f64::from(d),
            ];
        }
    }
    let n = portal_view.or.axis[0];
    let d = dot_product(&portal_view.pvs_origin, &n);
    [
        f64::from(n[0]),
        f64::from(n[1]),
        f64::from(n[2]),
        -f64::from(d),
    ]
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "viewport dimensions and millisecond clocks converted to f32 for projection and shader time"
)]
fn i32_to_f32(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "clamped finite window pixel coordinates rounded to i32 for depth readback"
)]
fn f32_to_i32_round(value: f32) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    value
        .round()
        .clamp(i32_to_f32(i32::MIN / 2), i32_to_f32(i32::MAX / 2)) as i32
}

/// Compute fixed-function GL blend state and gray channel for fullscreen software gamma
/// modulation when hardware `SDL_SetWindowBrightness` is unavailable (e.g. Wayland).
///
/// Returns `None` when `gamma` is effectively identity (`1.0`).
/// - `gamma > 1.0`: `GL_DST_COLOR + GL_ONE` (`dst * (1 + c)`), boosting midtones by `2^(1 - 1/gamma)`.
/// - `gamma < 1.0`: `GL_DST_COLOR + GL_ZERO` (`dst * c`), darkening midtones by `2^(1 - 1/gamma)`.
fn software_gamma_overlay_params(gamma: f32) -> Option<(u32, f32)> {
    if !gamma.is_finite() {
        return None;
    }
    let clamped = gamma.clamp(MIN_GAMMA, MAX_GAMMA);
    if (clamped - DEFAULT_GAMMA).abs() <= 0.001 {
        return None;
    }
    let gain = 2.0_f32.powf(1.0 - 1.0 / clamped);
    if clamped > DEFAULT_GAMMA {
        let boost = (gain - 1.0).clamp(0.0, 1.0);
        Some((
            GLS_SRCBLEND_DST_COLOR | GLS_DSTBLEND_ONE | GLS_DEPTHTEST_DISABLE,
            boost,
        ))
    } else {
        let scale = gain.clamp(0.0, 1.0);
        Some((
            GLS_SRCBLEND_DST_COLOR | GLS_DSTBLEND_ZERO | GLS_DEPTHTEST_DISABLE,
            scale,
        ))
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped [0.0, 255.0] sort tier converted to u8"
)]
fn sort_tier_from_f32(sort: f32) -> u8 {
    if !sort.is_finite() {
        return DrawSurfKey::sort_tier(ShaderSort::Opaque);
    }
    sort.round().clamp(0.0, 255.0) as u8
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped [0.0, 1.0] color channel scaled to u8"
)]
fn float_color_to_u8(channel: f32) -> u8 {
    if !channel.is_finite() {
        return 255;
    }
    (channel.clamp(0.0, 1.0) * 255.0).round() as u8
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "periodic animMap frame index reduced modulo frame_count in f64 before usize conversion"
)]
fn f64_to_usize_mod(value: f64, modulus: usize) -> usize {
    if !value.is_finite() || modulus <= 1 {
        return 0;
    }
    let rem = value.floor().rem_euclid(modulus as f64);
    (rem as usize) % modulus
}

fn usize_to_u16_sat(value: usize) -> u16 {
    u16::try_from(value).unwrap_or(u16::MAX)
}

fn usize_to_u8_sat(value: usize) -> u8 {
    u8::try_from(value).unwrap_or(u8::MAX)
}

const fn shader_texture_policies(shader: &Shader) -> (MipmapFilter, PicmipPolicy) {
    let mip = if shader.no_mip_maps {
        MipmapFilter::NoMipmap
    } else {
        MipmapFilter::Mipmapped
    };
    let picmip = if shader.no_mip_maps || shader.no_pic_mip {
        PicmipPolicy::Skip
    } else {
        PicmipPolicy::Apply
    };
    (mip, picmip)
}

const fn effective_picmip_level(picmip: u32, policy: PicmipPolicy) -> u32 {
    match policy {
        PicmipPolicy::Apply => picmip,
        PicmipPolicy::Skip => 0,
    }
}

fn apply_picmip_downscale(mut img: RgbaImageData, mip: MipmapFilter, picmip: u32) -> RgbaImageData {
    if mip != MipmapFilter::Mipmapped || picmip == 0 {
        return img;
    }
    for _ in 0..picmip.min(16) {
        if img.width <= 1 && img.height <= 1 {
            break;
        }
        img = crate::image_proc::mip_map(&img);
    }
    img
}

fn normalize_shadow_light_dir(light_dir: [f32; 3]) -> [f32; 3] {
    if !light_dir.iter().all(|c| c.is_finite()) {
        return [0.0, 0.0, 1.0];
    }
    let len = vector_length(&light_dir);
    if !len.is_finite() || len <= f32::EPSILON {
        [0.0, 0.0, 1.0]
    } else {
        [light_dir[0] / len, light_dir[1] / len, light_dir[2] / len]
    }
}

/// Ensure default GL state matches [`GLS_DEFAULT`] constant expectations in unit tests.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::gl_state::{GlCall, MockGl};
    use crate::shader::GLS_DEFAULT;

    #[test]
    fn helpers_normalize_paths_and_clamps() {
        assert_eq!(
            normalize_texture_name(r"Textures\Base_Wall\Metal.TGA"),
            "textures/base_wall/metal"
        );
        assert_eq!(sort_tier_from_f32(ShaderSort::Opaque.as_f32()), 3);
        assert_eq!(sort_tier_from_f32(f32::NAN), 3);
        assert_eq!(float_color_to_u8(-1.0), 0);
        assert_eq!(float_color_to_u8(0.5), 128);
        assert_eq!(float_color_to_u8(2.0), 255);
        assert_eq!(GLS_DEFAULT, GLS_DEPTHMASK_TRUE);
    }

    fn level0_upload_dims(calls: &[crate::gl_state::GlCall]) -> Vec<(i32, i32)> {
        calls
            .iter()
            .filter_map(|call| match *call {
                crate::gl_state::GlCall::TexImage2dRgba {
                    level: 0,
                    width,
                    height,
                    ..
                } => Some((width, height)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn picmip_reuploads_mipmapped_textures_and_preserves_nomipmap() {
        let wall_img = RgbaImageData {
            width: 256,
            height: 256,
            rgba: vec![200; 256 * 256 * 4],
        };
        let hud_img = RgbaImageData {
            width: 64,
            height: 64,
            rgba: vec![180; 64 * 64 * 4],
        };

        assert_eq!(
            (
                apply_picmip_downscale(wall_img.clone(), MipmapFilter::Mipmapped, 5).width,
                apply_picmip_downscale(wall_img.clone(), MipmapFilter::Mipmapped, 5).height,
            ),
            (8, 8)
        );
        let hud = apply_picmip_downscale(hud_img.clone(), MipmapFilter::NoMipmap, 5);
        assert_eq!((hud.width, hud.height), (64, 64));
        let min = apply_picmip_downscale(wall_img.clone(), MipmapFilter::Mipmapped, 16);
        assert_eq!((min.width, min.height), (1, 1));

        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        let wall_tex_0 = renderer.register_rgba_texture(
            "textures/test/wall",
            &wall_img,
            MipmapFilter::Mipmapped,
            TextureWrapMode::Repeat,
        );
        let hud_tex_0 = renderer.register_rgba_texture(
            "gfx/2d/hud_test",
            &hud_img,
            MipmapFilter::NoMipmap,
            TextureWrapMode::ClampToEdge,
        );
        assert_eq!(renderer.textures.len(), 2);

        // `r_picmip 0 -> 5`: re-uploads 256x256 mipmapped wall as 8x8; HUD stays untouched.
        renderer.gl_state_mut().gl_mut().clear_calls();
        renderer.set_picmip(5);
        assert_eq!(renderer.picmip(), 5);
        assert_eq!(renderer.textures.len(), 2);
        assert_eq!(
            level0_upload_dims(renderer.gl_state().gl().calls()),
            vec![(8, 8)],
            "set_picmip(5) must immediately re-upload 256x256 mipmapped texture as 8x8"
        );
        assert!(renderer.gl_state().gl().calls().iter().any(|call| matches!(
            call,
            crate::gl_state::GlCall::DeleteTexture(id) if *id == wall_tex_0
        )));
        assert!(
            !renderer.gl_state().gl().calls().iter().any(|call| matches!(
                call,
                crate::gl_state::GlCall::DeleteTexture(id) if *id == hud_tex_0
            ))
        );
        assert_ne!(
            renderer.resolve_texture_id(
                "textures/test/wall",
                MipmapFilter::Mipmapped,
                TextureWrapMode::Repeat,
                PicmipPolicy::Apply,
            ),
            wall_tex_0
        );
        assert_eq!(
            renderer.resolve_texture_id(
                "gfx/2d/hud_test",
                MipmapFilter::NoMipmap,
                TextureWrapMode::ClampToEdge,
                PicmipPolicy::Skip,
            ),
            hud_tex_0
        );

        // `r_picmip 5 -> 16`: clamps to 1x1 solid average color.
        renderer.gl_state_mut().gl_mut().clear_calls();
        renderer.set_picmip(16);
        assert_eq!(
            level0_upload_dims(renderer.gl_state().gl().calls()),
            vec![(1, 1)]
        );

        // `r_picmip 16 -> 0`: restores full 256x256 resolution without touching HUD.
        renderer.gl_state_mut().gl_mut().clear_calls();
        renderer.set_picmip(0);
        assert_eq!(renderer.picmip(), 0);
        assert_eq!(
            level0_upload_dims(renderer.gl_state().gl().calls()),
            vec![(256, 256)],
            "set_picmip(0) must restore full original 256x256 resolution"
        );
        assert_eq!(renderer.fastsky(), SkyRenderMode::Normal);
        renderer.set_fastsky(SkyRenderMode::Fast);
        assert_eq!(renderer.fastsky(), SkyRenderMode::Fast);
    }

    fn assert_full_viewport_black_clear(calls: &[crate::gl_state::GlCall], w: i32, h: i32) {
        use crate::gl_state::{DepthWrite, GL_SCISSOR_TEST, GlCall};

        let clear_idx = calls
            .iter()
            .position(|c| *c == GlCall::Clear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT))
            .expect("begin_frame must clear both color and depth buffers");
        let before_clear = &calls[..clear_idx];
        let after_clear = &calls[clear_idx + 1..];

        assert!(
            before_clear.contains(&GlCall::Viewport { x: 0, y: 0, w, h }),
            "begin_frame must reset viewport to full {w}x{h} before clearing"
        );
        assert!(
            before_clear.contains(&GlCall::Scissor { x: 0, y: 0, w, h }),
            "begin_frame must reset scissor to full {w}x{h} before clearing"
        );
        let disable_idx = before_clear
            .iter()
            .rposition(|c| *c == GlCall::Disable(GL_SCISSOR_TEST))
            .expect("begin_frame must disable GL_SCISSOR_TEST before clearing");
        assert!(
            !before_clear[disable_idx + 1..].contains(&GlCall::Enable(GL_SCISSOR_TEST)),
            "GL_SCISSOR_TEST must remain disabled during glClear"
        );
        assert!(
            before_clear.contains(&GlCall::ColorMask([true, true, true, true])),
            "begin_frame must enable full RGBA color mask before clearing"
        );
        assert!(
            before_clear.contains(&GlCall::DepthMask(DepthWrite::Enabled)),
            "begin_frame must enable depth mask before clearing"
        );
        assert!(
            before_clear.contains(&GlCall::ClearColor([0.0, 0.0, 0.0, 1.0])),
            "begin_frame must set solid opaque black clear color"
        );
        let reenable_idx = after_clear
            .iter()
            .position(|c| *c == GlCall::Enable(GL_SCISSOR_TEST))
            .expect("begin_frame must restore GL_SCISSOR_TEST after clearing");
        if let Some(first_draw_idx) = after_clear
            .iter()
            .position(|c| matches!(c, GlCall::DrawArraysStage { .. }))
        {
            assert!(
                reenable_idx < first_draw_idx,
                "full-viewport clear must finish before 2D UI draw commands flush"
            );
        }
    }

    #[test]
    fn begin_frame_clears_full_viewport_without_render_scene_after_3d_frame() {
        let mut renderer = Q3Renderer::headless(MockGl::new(), 1280, 720);

        // Frame 1: 3D world gameplay frame.
        renderer.begin_frame(StereoFrame::Center);
        let world_refdef = RefDef {
            x: 0,
            y: 0,
            width: 1280,
            height: 720,
            fov_x: 106.26,
            fov_y: 73.74,
            vieworg: [0.0, 0.0, 0.0],
            viewaxis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            time: 1000,
            rdflags: 0,
            ..RefDef::default()
        };
        renderer.render_scene(&world_refdef);
        let _ = renderer.end_frame();

        // Frame 2: Fullscreen 4:3 UI menu frame with NO `render_scene` call.
        renderer.gl_state_mut().gl_mut().clear_calls();
        renderer.begin_frame(StereoFrame::Center);
        renderer.set_color(Some([1.0, 1.0, 1.0, 1.0]));
        renderer.draw_stretch_pic(
            160.0,
            0.0,
            960.0,
            720.0,
            0.0,
            0.0,
            1.0,
            1.0,
            QHandle::INVALID,
        );
        let _ = renderer.end_frame();

        assert_eq!(renderer.last_frame_stats().cmds_2d_drawn, 1);
        assert_full_viewport_black_clear(renderer.gl_state().gl().calls(), 1280, 720);
    }

    #[test]
    fn noworldmodel_banner_subviewport_clears_depth_only_and_next_frame_clears_full_viewport() {
        use crate::gl_state::GlCall;

        let mut renderer = Q3Renderer::headless(MockGl::new(), 1280, 720);

        // Frame 1: 4:3 menu + `banner5.md3` 3D sub-viewport leaving GL scissor at (160, 540, 960, 180).
        renderer.begin_frame(StereoFrame::Center);
        renderer.draw_stretch_pic(
            160.0,
            0.0,
            960.0,
            720.0,
            0.0,
            0.0,
            1.0,
            1.0,
            QHandle::INVALID,
        );
        renderer.gl_state_mut().gl_mut().clear_calls();
        let banner_refdef = RefDef {
            x: 160,
            y: 0,
            width: 960,
            height: 180,
            fov_x: 72.0,
            fov_y: 25.0,
            vieworg: [0.0, 0.0, 0.0],
            viewaxis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            time: 1000,
            rdflags: RDF_NOWORLDMODEL,
            ..RefDef::default()
        };
        renderer.render_scene(&banner_refdef);
        let _ = renderer.end_frame();

        let banner_calls = renderer.gl_state().gl().calls();
        assert!(
            banner_calls.contains(&GlCall::Scissor {
                x: 160,
                y: 540,
                w: 960,
                h: 180,
            }),
            "banner5 sub-viewport must restrict GL scissor to its own rect"
        );
        assert!(
            banner_calls.contains(&GlCall::Clear(GL_DEPTH_BUFFER_BIT)),
            "RDF_NOWORLDMODEL sub-viewport must clear depth only"
        );
        assert!(
            !banner_calls
                .iter()
                .any(|c| matches!(c, GlCall::Clear(mask) if (mask & GL_COLOR_BUFFER_BIT) != 0)),
            "RDF_NOWORLDMODEL sub-viewport must NOT clear color buffer"
        );

        // Frame 2: next menu frame must reset viewport/scissor and clear the FULL 1280x720 buffer.
        renderer.gl_state_mut().gl_mut().clear_calls();
        renderer.begin_frame(StereoFrame::Center);
        let _ = renderer.end_frame();

        assert_full_viewport_black_clear(renderer.gl_state().gl().calls(), 1280, 720);
    }

    #[test]
    fn set_vid_size_updates_gl_config_and_issues_gl_viewport() {
        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        assert_eq!(renderer.gl_config().vid_width, 640);
        assert_eq!(renderer.gl_config().vid_height, 480);
        assert!(!renderer.gl_config().is_fullscreen);
        assert_eq!(renderer.vertex_light(), VertexLightMode::Lightmap);

        renderer.set_vid_size(1024, 768);
        renderer.set_fullscreen(FullscreenMode::Fullscreen);
        renderer.set_vertex_light(VertexLightMode::Vertex);

        assert_eq!(renderer.gl_config().vid_width, 1024);
        assert_eq!(renderer.gl_config().vid_height, 768);
        assert!((renderer.gl_config().window_aspect - (1024.0 / 768.0)).abs() < 1e-5);
        assert!(renderer.gl_config().is_fullscreen);
        assert_eq!(renderer.vertex_light(), VertexLightMode::Vertex);
        assert!(
            renderer
                .gl_state()
                .gl()
                .calls()
                .contains(&GlCall::Viewport {
                    x: 0,
                    y: 0,
                    w: 1024,
                    h: 768,
                })
        );

        // Clamps non-positive dimensions to 1x1 safely.
        renderer.set_vid_size(0, -10);
        assert_eq!(renderer.gl_config().vid_width, 1);
        assert_eq!(renderer.gl_config().vid_height, 1);
    }

    #[test]
    fn dlight_pass_uses_dst_color_one_for_standard_lights_and_one_one_for_additive() {
        use crate::gl_state::{GL_DST_COLOR, GL_ONE};

        assert_eq!(
            dlight_pass_state_bits(DlightBlendMode::Modulate),
            GLS_SRCBLEND_DST_COLOR | GLS_DSTBLEND_ONE | GLS_DEPTHFUNC_EQUAL,
            "standard RE_AddLightToScene (e.g. Quad Damage) must use DST_COLOR | ONE"
        );
        assert_eq!(
            dlight_pass_state_bits(DlightBlendMode::Additive),
            GLS_SRCBLEND_ONE | GLS_DSTBLEND_ONE | GLS_DEPTHFUNC_EQUAL,
            "explicit RE_AddAdditiveLightToScene must use ONE | ONE"
        );

        let mut shaders = ShaderRegistry::new();
        shaders.load_shader_text(
            "scripts/test_wall.shader",
            "textures/base_wall/concrete\n{\n    {\n        map *white\n    }\n}\n",
        );
        let mut renderer =
            Q3Renderer::with_assets(MockGl::new(), shaders, Box::new(EmptyAssets), 640, 480);
        let shader_handle = renderer.register_shader_internal(
            "textures/base_wall/concrete",
            LIGHTMAP_NONE,
            MipMode::MipMap,
        );
        let shader = renderer
            .shaders
            .get(usize::try_from(shader_handle.raw()).unwrap_or(0))
            .clone();
        assert!(shader.sort <= ShaderSort::Opaque.as_f32());

        let render_dlight_quad = |r: &mut Q3Renderer<MockGl>, dlights: &[DLight]| {
            r.tess.clear();
            r.tess.xyz = vec![
                [0.0, -32.0, -32.0],
                [0.0, 32.0, -32.0],
                [0.0, 32.0, 32.0],
                [0.0, -32.0, 32.0],
            ];
            r.tess.normal = vec![[1.0, 0.0, 0.0]; 4];
            r.tess.tex_coords = vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
            r.tess.lightmap_coords = vec![[0.5, 0.5]; 4];
            r.tess.vertex_colors = vec![[255, 255, 255, 255]; 4];
            r.tess.indices = vec![0, 1, 2, 0, 2, 3];
            r.tess.dlight_bits = 1;
            r.gl_state_mut().gl_mut().clear_calls();
            r.render_tess_stages(
                &shader,
                LIGHTMAP_NONE,
                0,
                [64.0, 0.0, 0.0],
                [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                [255, 255, 255, 255],
                [0.0, 0.0],
                &LightSample::default(),
                dlights,
            );
        };

        // 1. Standard Quad Damage dlight (`add_light_to_scene`) -> GL_DST_COLOR, GL_ONE.
        renderer.clear_scene();
        renderer.add_light_to_scene([32.0, 0.0, 0.0], 200.0, [0.2, 0.2, 1.0]);
        let std_dlights = vec![renderer.scene.lights[0].to_dlight()];
        render_dlight_quad(&mut renderer, &std_dlights);
        let calls = renderer.gl_state().gl().calls();
        assert!(calls.contains(&GlCall::BlendFunc {
            src: GL_DST_COLOR,
            dst: GL_ONE,
        }));
        assert!(!calls.contains(&GlCall::BlendFunc {
            src: GL_ONE,
            dst: GL_ONE,
        }));

        // 2. Explicit additive dlight (`add_additive_light_to_scene`) -> GL_ONE, GL_ONE.
        renderer.clear_scene();
        renderer.add_additive_light_to_scene([32.0, 0.0, 0.0], 200.0, [0.2, 0.2, 1.0]);
        let add_dlights = vec![renderer.scene.lights[0].to_dlight()];
        render_dlight_quad(&mut renderer, &add_dlights);
        assert!(
            renderer
                .gl_state()
                .gl()
                .calls()
                .contains(&GlCall::BlendFunc {
                    src: GL_ONE,
                    dst: GL_ONE,
                })
        );

        // 3. `r_dynamiclight 0` skips dlight projection entirely.
        renderer.set_dynamic_lights(DynamicLightMode::Disabled);
        assert_eq!(renderer.dynamic_lights(), DynamicLightMode::Disabled);
        renderer.clear_scene();
        renderer.add_light_to_scene([32.0, 0.0, 0.0], 200.0, [0.2, 0.2, 1.0]);
        render_dlight_quad(&mut renderer, &std_dlights);
        assert!(
            !renderer
                .gl_state()
                .gl()
                .calls()
                .contains(&GlCall::BlendFunc {
                    src: GL_DST_COLOR,
                    dst: GL_ONE,
                })
        );
    }

    #[test]
    fn high_uptime_server_time_keeps_scroll_and_anim_map_smooth() {
        let mut shaders = ShaderRegistry::new();
        shaders.load_shader_text(
            "scripts/high_uptime_test.shader",
            "textures/test/scroll_anim\n{\n    {\n        animMap 10 tex0 tex1 tex2 tex3\n        tcMod scroll 0.5 0.25\n    }\n}\n",
        );
        let mut renderer =
            Q3Renderer::with_assets(MockGl::new(), shaders, Box::new(EmptyAssets), 640, 480);
        let handle = renderer.register_shader_internal(
            "textures/test/scroll_anim",
            LIGHTMAP_NONE,
            MipMode::MipMap,
        );
        let shader = renderer
            .shaders
            .get(usize::try_from(handle.raw()).unwrap_or(0))
            .clone();
        let stage = &shader.stages[0];

        // Simulate an internet server with 17.3 days of uptime (~1.5e9 ms).
        // Old `f32` `shader_time` quantized to 128ms steps (7.8 FPS slideshow) and
        // `f32_to_usize_floor` clamped at 1_000_000.0 freezing `animMap` forever.
        let base_ms = 1_500_000_000_i32;

        // 1. `tcMod scroll` must advance smoothly on every single 16 ms frame.
        let mut u_samples = Vec::new();
        for frame in 0..8_i32 {
            let t_ms = base_ms + frame * 16;
            renderer.tess.clear();
            renderer.tess.shader_time = f64::from(t_ms) * 0.001 - shader.time_offset;
            renderer.tess.xyz.push([0.0, 0.0, 0.0]);
            renderer.tess.normal.push([0.0, 0.0, 1.0]);
            renderer.tess.tex_coords.push([0.0, 0.0]);
            renderer.tess.lightmap_coords.push([0.0, 0.0]);
            renderer.tess.vertex_colors.push([255, 255, 255, 255]);
            renderer.tess.evaluate_stage(
                stage,
                &renderer.wave_tables,
                &renderer.noise,
                [0.0; 3],
                [255, 255, 255, 255],
                [0.0, 0.0],
                &LightSample::default(),
            );
            u_samples.push(renderer.tess.stage_tex_coords[0][0]);
        }
        for pair in u_samples.windows(2) {
            let delta = (pair[1] - pair[0]).rem_euclid(1.0);
            assert!(
                (delta - 0.008).abs() < 1e-4,
                "tcMod scroll must advance by 0.5 * 0.016 = 0.008 every 16ms at 1.5e9ms uptime (got {delta} between {} and {})",
                pair[0],
                pair[1]
            );
        }

        // 2. `animMap 10 tex0 tex1 tex2 tex3` must cycle through all 4 frames at 1.5e9 ms uptime.
        let frames: Vec<&str> = (0..4_i32)
            .map(|step| {
                let st = f64::from(base_ms + step * 100) * 0.001;
                select_bundle_image_name(&stage.bundle[0], st)
            })
            .collect();
        assert_eq!(
            frames,
            vec!["tex0", "tex1", "tex2", "tex3"],
            "animMap must cycle cleanly without freezing at 1.5e9 ms server uptime"
        );
    }

    fn build_test_video_map_roq(fps: u16, frames_yuv: &[(u8, u8, u8)]) -> Vec<u8> {
        use ioq3_qcommon::roq::{Quad8Op, RoqCodebook2x2, RoqCodebook4x4, RoqEncoder};

        let mut enc = RoqEncoder::new(fps);
        enc.push_quad_info(16, 16).expect("valid 16x16 quad info");
        let two: Vec<RoqCodebook2x2> = frames_yuv
            .iter()
            .map(|&(y, u, v)| RoqCodebook2x2::solid(y, u, v))
            .collect();
        let four: Vec<RoqCodebook4x4> = (0..frames_yuv.len())
            .map(|idx| RoqCodebook4x4::uniform(u8::try_from(idx).expect("idx fits u8")))
            .collect();
        enc.push_codebook(&two, &four).expect("valid codebook");
        for idx in 0..frames_yuv.len() {
            let quads = [Quad8Op::Sld(u8::try_from(idx).expect("idx fits u8")); 4];
            enc.push_quad_vq(0, 0, &quads).expect("valid VQ frame");
        }
        enc.finish()
    }

    fn make_monitor_refdef(time_ms: i32) -> RefDef {
        RefDef {
            x: 0,
            y: 0,
            width: 640,
            height: 480,
            fov_x: 90.0,
            fov_y: 73.74,
            vieworg: [0.0, 0.0, 0.0],
            viewaxis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            time: time_ms,
            rdflags: RDF_NOWORLDMODEL,
            areamask: [0; 32],
            text: Default::default(),
        }
    }

    fn build_synthetic_flare_and_lightmap_bsp(
        flare_origin: [f32; 3],
        flare_normal: [f32; 3],
        flare_color: [f32; 3],
        lightmap_rgb: [u8; 3],
    ) -> Vec<u8> {
        let mut lumps: [Vec<u8>; 17] = std::array::from_fn(|_| Vec::new());

        // Lump 1: 1 shader (`textures/test/flare`, 72 bytes).
        let mut shader = vec![0_u8; 72];
        let name = b"textures/test/flare";
        shader[..name.len()].copy_from_slice(name);
        lumps[1] = shader;

        // Lump 4: 1 leaf (48 bytes) covering [-512..512]^3 with 1 marksurface.
        let mut leaf = Vec::with_capacity(48);
        leaf.extend_from_slice(&0_i32.to_le_bytes()); // cluster
        leaf.extend_from_slice(&0_i32.to_le_bytes()); // area
        for &m in &[-512_i32, -512, -512, 512, 512, 512] {
            leaf.extend_from_slice(&m.to_le_bytes());
        }
        leaf.extend_from_slice(&0_i32.to_le_bytes()); // first_leaf_surface
        leaf.extend_from_slice(&1_i32.to_le_bytes()); // num_leaf_surfaces
        leaf.extend_from_slice(&0_i32.to_le_bytes()); // first_leaf_brush
        leaf.extend_from_slice(&0_i32.to_le_bytes()); // num_leaf_brushes
        lumps[4] = leaf;

        // Lump 5: 1 leafsurface pointing to surface 0.
        lumps[5].extend_from_slice(&0_i32.to_le_bytes());

        // Lump 7: 1 world model (40 bytes).
        let mut model = Vec::with_capacity(40);
        for &b in &[-512.0_f32, -512.0, -512.0, 512.0, 512.0, 512.0] {
            model.extend_from_slice(&b.to_le_bytes());
        }
        model.extend_from_slice(&0_i32.to_le_bytes()); // first_surface
        model.extend_from_slice(&1_i32.to_le_bytes()); // num_surfaces
        model.extend_from_slice(&0_i32.to_le_bytes()); // first_brush
        model.extend_from_slice(&0_i32.to_le_bytes()); // num_brushes
        lumps[7] = model;

        // Lump 13: 1 MST_FLARE surface (104 bytes).
        let mut surf = vec![0_u8; 104];
        surf[0..4].copy_from_slice(&0_i32.to_le_bytes()); // shader_num
        surf[4..8].copy_from_slice(&(-1_i32).to_le_bytes()); // fog_num
        surf[8..12].copy_from_slice(&4_i32.to_le_bytes()); // MST_FLARE
        surf[28..32].copy_from_slice(&(-3_i32).to_le_bytes()); // LIGHTMAP_BY_VERTEX
        for (i, &c) in flare_origin.iter().enumerate() {
            surf[48 + i * 4..52 + i * 4].copy_from_slice(&c.to_le_bytes());
        }
        for (i, &c) in flare_color.iter().enumerate() {
            surf[60 + i * 4..64 + i * 4].copy_from_slice(&c.to_le_bytes());
        }
        for (i, &c) in flare_normal.iter().enumerate() {
            surf[84 + i * 4..88 + i * 4].copy_from_slice(&c.to_le_bytes());
        }
        lumps[13] = surf;

        // Lump 14: 1 lightmap page (128 * 128 * 3 bytes).
        let mut lm = Vec::with_capacity(128 * 128 * 3);
        for _ in 0..(128 * 128) {
            lm.extend_from_slice(&lightmap_rgb);
        }
        lumps[14] = lm;

        let mut bsp = Vec::new();
        bsp.extend_from_slice(b"IBSP");
        bsp.extend_from_slice(&46_i32.to_le_bytes());
        let mut offset = 8 + 17 * 8;
        for lump in &lumps {
            bsp.extend_from_slice(&i32::try_from(offset).unwrap_or(0).to_le_bytes());
            bsp.extend_from_slice(&i32::try_from(lump.len()).unwrap_or(0).to_le_bytes());
            offset += lump.len();
        }
        for lump in &lumps {
            bsp.extend_from_slice(lump);
        }
        bsp
    }

    fn standard_world_refdef(time: i32, rdflags: i32) -> RefDef {
        RefDef {
            x: 0,
            y: 0,
            width: 640,
            height: 480,
            fov_x: 90.0,
            fov_y: 90.0,
            vieworg: [0.0, 0.0, 0.0],
            viewaxis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            time,
            rdflags,
            ..RefDef::default()
        }
    }

    fn make_monitor_poly() -> [PolyVert; 4] {
        [
            PolyVert {
                xyz: [100.0, -32.0, -32.0],
                st: [0.0, 1.0],
                modulate: [255, 255, 255, 255],
            },
            PolyVert {
                xyz: [100.0, 32.0, -32.0],
                st: [1.0, 1.0],
                modulate: [255, 255, 255, 255],
            },
            PolyVert {
                xyz: [100.0, 32.0, 32.0],
                st: [1.0, 0.0],
                modulate: [255, 255, 255, 255],
            },
            PolyVert {
                xyz: [100.0, -32.0, 32.0],
                st: [0.0, 0.0],
                modulate: [255, 255, 255, 255],
            },
        ]
    }

    #[test]
    fn video_map_shader_animates_skips_same_frame_loops_and_resets_on_world_load() {
        use ioq3_qcommon::roq::RoqYuvTables;

        let frames_yuv = [(210, 128, 240), (170, 32, 32), (130, 240, 128)];
        let yuv = RoqYuvTables::new();
        let expected_rgba: Vec<[u8; 4]> = frames_yuv
            .iter()
            .map(|&(y, u, v)| yuv.yuv_to_rgba(y, u, v))
            .collect();

        let mut assets = MemoryAssets::new();
        assets.insert(
            "video/arena_screen.roq",
            build_test_video_map_roq(10, &frames_yuv),
        );

        let mut shaders = ShaderRegistry::new();
        shaders.load_shader_text(
            "scripts/video_test.shader",
            "textures/monitors/arena\n{\n    {\n        videoMap arena_screen.roq\n    }\n}\n",
        );

        let mut renderer =
            Q3Renderer::with_assets(MockGl::new(), shaders, Box::new(assets), 640, 480);
        let shader_handle = renderer.register_shader("textures/monitors/arena");
        let poly = make_monitor_poly();

        let render_at = |r: &mut Q3Renderer<MockGl>, t_ms: i32| -> Vec<[u8; 4]> {
            r.gl_state_mut().gl_mut().clear_calls();
            r.clear_scene();
            r.add_poly_to_scene(shader_handle, &poly);
            r.render_scene(&make_monitor_refdef(t_ms));
            r.gl_state()
                .gl()
                .calls()
                .iter()
                .filter_map(|call| match call {
                    GlCall::TexImage2dRgba { level: 0, rgba, .. } if rgba.len() >= 4 => {
                        Some([rgba[0], rgba[1], rgba[2], rgba[3]])
                    }
                    _ => None,
                })
                .collect()
        };

        // Frame 0 at t = 1000 ms uploads frame 0 pixel data.
        assert_eq!(render_at(&mut renderer, 1_000), vec![expected_rgba[0]]);
        assert_eq!(renderer.video_maps().active_count(), 1);
        assert_eq!(
            renderer.video_maps().uploaded_frames("arena_screen.roq"),
            Some(1)
        );

        // Same timestamp and intra-frame timestamp (+40 ms < 100 ms): zero GL uploads.
        assert!(
            render_at(&mut renderer, 1_000).is_empty(),
            "same refdef.time must skip redundant GL texture upload"
        );
        assert!(
            render_at(&mut renderer, 1_040).is_empty(),
            "intra-frame refdef.time must skip redundant GL texture upload"
        );

        // Advance through frame 1, frame 2, and loop past EOF back to frame 0.
        assert_eq!(render_at(&mut renderer, 1_100), vec![expected_rgba[1]]);
        assert_eq!(render_at(&mut renderer, 1_200), vec![expected_rgba[2]]);
        assert_eq!(
            render_at(&mut renderer, 1_300),
            vec![expected_rgba[0]],
            "videoMap stream must loop seamlessly past EOF back to frame 0"
        );
        assert_eq!(
            renderer.video_maps().uploaded_frames("arena_screen.roq"),
            Some(4)
        );

        // Loading a new world map resets active world videoMap decoders.
        let _ = renderer.load_world_bytes(&[]);
        assert_eq!(
            renderer.video_maps().active_count(),
            0,
            "load_world_bytes must clear active videoMap decoders"
        );
    }

    #[test]
    fn missing_video_map_shader_degrades_gracefully_to_default_texture() {
        let mut shaders = ShaderRegistry::new();
        shaders.load_shader_text(
            "scripts/missing_video.shader",
            "textures/monitors/missing\n{\n    {\n        videoMap nonexistent_clip.roq\n    }\n}\n",
        );

        let mut renderer =
            Q3Renderer::with_assets(MockGl::new(), shaders, Box::new(EmptyAssets), 640, 480);
        let shader_handle = renderer.register_shader("textures/monitors/missing");
        let default_tex = renderer.default_tex_id();
        let poly = make_monitor_poly();

        renderer.gl_state_mut().gl_mut().clear_calls();
        renderer.clear_scene();
        renderer.add_poly_to_scene(shader_handle, &poly);
        renderer.render_scene(&make_monitor_refdef(500));

        let calls = renderer.gl_state().gl().calls();
        let uploads = calls
            .iter()
            .filter(|call| matches!(call, GlCall::TexImage2dRgba { .. }))
            .count();
        assert_eq!(
            uploads, 0,
            "missing videoMap asset must not upload any texture"
        );
        assert!(
            calls.contains(&GlCall::BindTexture2d(default_tex)),
            "missing videoMap shader must bind default_tex_id cleanly"
        );
        assert_eq!(renderer.video_maps().active_count(), 0);
    }

    #[test]
    fn flares_enabled_renders_additive_corona_quads_and_disabled_renders_none() {
        use crate::gl_state::{GL_DEPTH_TEST, GL_ONE};

        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        let dlight_tex = renderer.dlight_tex_id();

        // 1. Default `r_flares = 0` renders no flare quads for active dynamic lights.
        renderer.begin_frame(StereoFrame::Center);
        renderer.clear_scene();
        renderer.add_light_to_scene([128.0, 0.0, 0.0], 200.0, [1.0, 0.8, 0.4]);
        renderer.render_scene(&standard_world_refdef(1000, 0));
        let _ = renderer.end_frame();
        assert_eq!(renderer.last_frame_stats().flares_drawn, 0);

        // 2. `r_flares = 1` renders an additive corona quad using `dlight_tex_id`.
        renderer.set_flare_config(FlareConfig {
            enabled: true,
            size: 40.0,
            fade: 7.0,
            coeff: 150.0,
        });
        renderer.gl_state_mut().gl_mut().clear_calls();
        renderer.begin_frame(StereoFrame::Center);
        renderer.clear_scene();
        renderer.add_light_to_scene([128.0, 0.0, 0.0], 200.0, [1.0, 0.8, 0.4]);
        renderer.render_scene(&standard_world_refdef(1000, 0));
        let _ = renderer.end_frame();

        assert_eq!(renderer.last_frame_stats().flares_drawn, 1);
        let calls = renderer.gl_state().gl().calls();
        assert!(calls.contains(&GlCall::BindTexture2d(dlight_tex)));
        assert!(calls.contains(&GlCall::BlendFunc {
            src: GL_ONE,
            dst: GL_ONE,
        }));
        assert!(calls.contains(&GlCall::Disable(GL_DEPTH_TEST)));
        assert!(calls.contains(&GlCall::ReadDepthPixel { x: 320, y: 240 }));

        // 3. `RDF_NOWORLDMODEL` suppresses flare rendering even when `r_flares = 1`.
        renderer.begin_frame(StereoFrame::Center);
        renderer.clear_scene();
        renderer.add_light_to_scene([128.0, 0.0, 0.0], 200.0, [1.0, 0.8, 0.4]);
        renderer.render_scene(&standard_world_refdef(1200, RDF_NOWORLDMODEL));
        let _ = renderer.end_frame();
        assert_eq!(renderer.last_frame_stats().flares_drawn, 0);

        // 4. Turning `r_flares` back to 0 clears flares and renders none.
        renderer.set_flare_config(FlareConfig::default());
        renderer.begin_frame(StereoFrame::Center);
        renderer.clear_scene();
        renderer.add_light_to_scene([128.0, 0.0, 0.0], 200.0, [1.0, 0.8, 0.4]);
        renderer.render_scene(&standard_world_refdef(1400, 0));
        let _ = renderer.end_frame();
        assert_eq!(renderer.last_frame_stats().flares_drawn, 0);
    }

    #[test]
    fn flares_render_for_bsp_world_flare_surfaces_and_respect_depth_occlusion() {
        let bsp = build_synthetic_flare_and_lightmap_bsp(
            [128.0, 0.0, 0.0],
            [-1.0, 0.0, 0.0],
            [1.0, 0.6, 0.2],
            [40, 40, 40],
        );
        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        renderer
            .load_world_bytes(&bsp)
            .expect("synthetic BSP with flare surface must load");

        // Disabled -> 0 flares.
        renderer.begin_frame(StereoFrame::Center);
        renderer.clear_scene();
        renderer.render_scene(&standard_world_refdef(1000, 0));
        let _ = renderer.end_frame();
        assert_eq!(renderer.last_frame_stats().flares_drawn, 0);

        // Enabled -> BSP WorldSurface::Flare renders 1 corona quad.
        renderer.set_flare_config(FlareConfig {
            enabled: true,
            size: 40.0,
            fade: 7.0,
            coeff: 150.0,
        });
        renderer.begin_frame(StereoFrame::Center);
        renderer.clear_scene();
        renderer.render_scene(&standard_world_refdef(1000, 0));
        let _ = renderer.end_frame();
        assert_eq!(renderer.last_frame_stats().flares_drawn, 1);

        // Depth buffer occluded (depth = 0.0 at near plane) -> fades out to 0 quads.
        renderer
            .gl_state_mut()
            .gl_mut()
            .set_depth_pixel_response(0.0);
        renderer.begin_frame(StereoFrame::Center);
        renderer.clear_scene();
        renderer.render_scene(&standard_world_refdef(1500, 0));
        let _ = renderer.end_frame();
        renderer.begin_frame(StereoFrame::Center);
        renderer.clear_scene();
        renderer.render_scene(&standard_world_refdef(2500, 0));
        let _ = renderer.end_frame();
        assert_eq!(renderer.last_frame_stats().flares_drawn, 0);
    }

    #[test]
    fn overbright_bits_clamps_and_adjusts_map_overbright_on_bsp_load() {
        let bsp = build_synthetic_flare_and_lightmap_bsp(
            [128.0, 0.0, 0.0],
            [-1.0, 0.0, 0.0],
            [1.0, 1.0, 1.0],
            [40, 40, 40],
        );
        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);

        renderer.set_overbright_bits(-4);
        assert_eq!(renderer.overbright_bits(), 0);
        assert_eq!(renderer.effective_map_overbright_bits(), 2);
        renderer.load_world_bytes(&bsp).expect("load ob=0");
        assert_eq!(renderer.world().expect("world").lightmaps()[0].rgba[0], 160);

        renderer.set_overbright_bits(1);
        assert_eq!(renderer.overbright_bits(), 1);
        assert_eq!(renderer.effective_map_overbright_bits(), 1);
        renderer.load_world_bytes(&bsp).expect("load ob=1");
        assert_eq!(renderer.world().expect("world").lightmaps()[0].rgba[0], 80);

        renderer.set_overbright_bits(9);
        assert_eq!(renderer.overbright_bits(), 2);
        assert_eq!(renderer.effective_map_overbright_bits(), 0);
        renderer.load_world_bytes(&bsp).expect("load ob=2");
        assert_eq!(renderer.world().expect("world").lightmaps()[0].rgba[0], 40);
    }

    #[test]
    fn software_gamma_clamps_range_and_emits_fullscreen_modulation() {
        use crate::gl_state::{GL_DST_COLOR, GL_ONE, GL_ZERO};

        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);

        // Clamping checks (`0.5..=3.0`, NaN -> `1.0`).
        renderer.set_software_gamma(0.1);
        assert!((renderer.software_gamma() - 0.5).abs() < 1e-6);
        assert!(renderer.software_gamma_table().is_monotonic());
        assert!(renderer.software_gamma_table().red[128] < 128);

        renderer.set_software_gamma(5.0);
        assert!((renderer.software_gamma() - 3.0).abs() < 1e-6);
        assert!(renderer.software_gamma_table().is_monotonic());
        assert!(renderer.software_gamma_table().red[128] > 128);

        renderer.set_software_gamma(f32::NAN);
        assert!((renderer.software_gamma() - 1.0).abs() < 1e-6);
        assert!(renderer.software_gamma_table().is_identity());

        // Identity gamma emits no fullscreen modulation pass.
        renderer.begin_frame(StereoFrame::Center);
        renderer.gl_state_mut().gl_mut().clear_calls();
        let _ = renderer.end_frame();
        assert!(
            !renderer
                .gl_state()
                .gl()
                .calls()
                .iter()
                .any(|c| matches!(c, GlCall::DrawArraysStage { .. }))
        );

        // Brightening gamma (> 1.0) emits `GL_DST_COLOR + GL_ONE` fullscreen quad.
        renderer.set_software_gamma(2.0);
        renderer.begin_frame(StereoFrame::Center);
        renderer.gl_state_mut().gl_mut().clear_calls();
        let _ = renderer.end_frame();
        let bright_calls = renderer.gl_state().gl().calls();
        assert!(bright_calls.contains(&GlCall::BlendFunc {
            src: GL_DST_COLOR,
            dst: GL_ONE,
        }));
        assert!(bright_calls.contains(&GlCall::BindTexture2d(renderer.white_tex_id())));

        // Darkening gamma (< 1.0) emits `GL_DST_COLOR + GL_ZERO` fullscreen quad.
        renderer.set_software_gamma(0.5);
        renderer.begin_frame(StereoFrame::Center);
        renderer.gl_state_mut().gl_mut().clear_calls();
        let _ = renderer.end_frame();
        let dark_calls = renderer.gl_state().gl().calls();
        assert!(dark_calls.contains(&GlCall::BlendFunc {
            src: GL_DST_COLOR,
            dst: GL_ZERO,
        }));
    }

    #[test]
    fn multisample_enables_gl_multisample_and_persists_across_begin_frame() {
        use crate::gl_state::GL_MULTISAMPLE;

        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        assert!(!renderer.is_multisample_enabled());

        renderer.gl_state_mut().gl_mut().clear_calls();
        renderer.set_multisample(MultisampleMode::Enabled);
        assert!(renderer.is_multisample_enabled());
        assert!(
            renderer
                .gl_state()
                .gl()
                .calls()
                .contains(&GlCall::Enable(GL_MULTISAMPLE))
        );

        renderer.gl_state_mut().gl_mut().clear_calls();
        renderer.begin_frame(StereoFrame::Center);
        assert!(
            renderer
                .gl_state()
                .gl()
                .calls()
                .contains(&GlCall::Enable(GL_MULTISAMPLE))
        );

        renderer.gl_state_mut().gl_mut().clear_calls();
        renderer.set_multisample(MultisampleMode::Disabled);
        assert!(!renderer.is_multisample_enabled());
        assert!(
            renderer
                .gl_state()
                .gl()
                .calls()
                .contains(&GlCall::Disable(GL_MULTISAMPLE))
        );
    }
}
