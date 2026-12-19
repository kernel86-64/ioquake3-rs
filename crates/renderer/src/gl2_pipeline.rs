//! Live `OpenGL2` (`cl_renderer opengl2`) pipeline integration.
//!
//! Coordinates GLSL shader program synthesis and caching ([`crate::gl2_vbo`]),
//! cascaded sun shadow maps and projected entity blob shadows ([`crate::gl2_shadows`]),
//! and HDR auto-exposure / filmic tone-mapping / bloom post-processing ([`crate::gl2_fbo`]).
//! Automatically falls back to the classic `OpenGL1` fixed-function path when the active
//! OpenGL context does not expose OpenGL 2.1+ / GLSL capabilities.

use crate::frustum::ViewParms;
use crate::gl_state::{GlApi, GlDriverInfo, GlStateTracker};
use crate::gl2_fbo::{
    AutoExposureState, BokehMode, FboRegistry, HdrMode, PostProcessConfig, PostProcessPass,
    SsaoMode, SunRaysMode, compute_filmic_tonemap, compute_luminance_log_average, linear_to_srgb,
    plan_postprocess_frame, srgb_to_linear,
};
use crate::gl2_shadows::{
    CascadeSplitConfig, PShadowSpec, PbrMaterial, SunCascade, build_pshadow_projection,
    compute_sun_cascades, evaluate_pbr_direct,
};
use crate::gl2_vbo::{
    GENERICDEF_USE_FOG, GENERICDEF_USE_RGBAGEN, GENERICDEF_USE_TCGEN_AND_TCMOD, GlslProgramCache,
    GlslProgramFamily, GlslProgramKey, GlslShaderSource, LIGHTDEF_USE_LIGHT_VECTOR,
    LIGHTDEF_USE_LIGHT_VERTEX, LIGHTDEF_USE_LIGHTMAP, LIGHTDEF_USE_NORMALMAP,
    LIGHTDEF_USE_SHADOWMAP, LIGHTDEF_USE_SPECULARMAP, SHADOWMAPDEF_USE_VERTEX_ANIMATION,
};
use crate::shader::{CullType, GLS_DEPTHTEST_DISABLE, GLS_DSTBLEND_ONE, GLS_SRCBLEND_SRC_ALPHA};

/// Maximum number of projected entity blob shadows computed per frame (`MAX_PSHADOWS`).
pub const MAX_FRAME_PSHADOWS: usize = 16;

/// Default normalized directional sun vector when the BSP provides no explicit sun entity.
pub const DEFAULT_SUN_DIRECTION: [f32; 3] = [0.351_123_45, 0.250_802_46, 0.902_888_83];

const DEFAULT_PSHADOW_DIST: f32 = 128.0;
const MIN_EXPOSURE: f32 = 0.05;
const MAX_EXPOSURE: f32 = 8.0;
const HDR_FILMIC_WHITE_POINT: f32 = 11.2;
const PSHADOW_ATTENUATION: f32 = 0.72;
const MAX_ADAPT_DT_SECS: f32 = 0.25;
const FALLBACK_SCENE_LUM: f32 = 0.25;

/// Active renderer backend selection (`cl_renderer opengl1|opengl2`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum RendererBackend {
    /// Classic Quake III fixed-function OpenGL 1.x renderer (`cl_renderer opengl1`).
    #[default]
    OpenGl1,
    /// Modern GLSL / HDR / cascaded shadow-map `OpenGL2` renderer (`cl_renderer opengl2`).
    OpenGl2,
}

impl RendererBackend {
    /// Parse a Quake III `cl_renderer` cvar string (`"opengl1"` or `"opengl2"`).
    ///
    /// Accepts `"opengl2"` and `"gl2"` (case-insensitive) as [`Self::OpenGl2`];
    /// all other values default safely to [`Self::OpenGl1`].
    #[must_use]
    pub fn from_cvar_str(value: &str) -> Self {
        let trimmed = value.trim();
        if trimmed.eq_ignore_ascii_case("opengl2") || trimmed.eq_ignore_ascii_case("gl2") {
            Self::OpenGl2
        } else {
            Self::OpenGl1
        }
    }

    /// Canonical Quake III cvar string for this backend.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenGl1 => "opengl1",
            Self::OpenGl2 => "opengl2",
        }
    }

    /// Returns `true` when this backend is [`Self::OpenGl2`].
    #[must_use]
    pub const fn is_opengl2(self) -> bool {
        matches!(self, Self::OpenGl2)
    }

    /// Synthetic renderer label for [`crate::types::GlConfig::renderer_string`].
    #[must_use]
    pub const fn renderer_label(self) -> &'static str {
        match self {
            Self::OpenGl1 => "ioq3-renderer (Rust GL1)",
            Self::OpenGl2 => "ioq3-renderer (Rust GL2)",
        }
    }
}

/// Detected OpenGL 2.1+ / GLSL context capabilities used to gate safe `OpenGl2` -> `OpenGl1` fallback.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Gl2Capabilities {
    /// Parsed OpenGL major version (for example `2`, `3`, `4`).
    pub gl_major: u32,
    /// Parsed OpenGL minor version (for example `1`, `3`, `5`).
    pub gl_minor: u32,
    /// Target GLSL language version (for example `120`, `150`, `330`), or `0` if unsupported.
    pub glsl_version: u32,
    /// Whether the GL context supports GLSL vertex/fragment shaders (OpenGL >= 2.1 or ARB extensions).
    pub glsl_supported: bool,
    /// Whether offscreen framebuffer objects are supported (OpenGL >= 3.0 or ARB/EXT FBO).
    pub fbo_supported: bool,
    /// Whether 16-bit floating-point HDR color attachments are supported.
    pub hdr_float_supported: bool,
}

impl Default for Gl2Capabilities {
    fn default() -> Self {
        Self::modern_default()
    }
}

impl Gl2Capabilities {
    /// Capabilities representing a legacy OpenGL 1.3 fixed-function context without GLSL.
    #[must_use]
    pub const fn gl1_only() -> Self {
        Self {
            gl_major: 1,
            gl_minor: 3,
            glsl_version: 0,
            glsl_supported: false,
            fbo_supported: false,
            hdr_float_supported: false,
        }
    }

    /// Capabilities representing a modern OpenGL 3.3 / GLSL 150 context with FBO and HDR support.
    #[must_use]
    pub const fn modern_default() -> Self {
        Self {
            gl_major: 3,
            gl_minor: 3,
            glsl_version: 150,
            glsl_supported: true,
            fbo_supported: true,
            hdr_float_supported: true,
        }
    }

    /// Infer GL2/GLSL capabilities from a queried [`GlDriverInfo`].
    #[must_use]
    pub fn from_driver_info(info: &GlDriverInfo) -> Self {
        Self::from_version_and_extensions(&info.version, &info.extensions)
    }

    /// Parse OpenGL version and extension strings into [`Gl2Capabilities`].
    #[must_use]
    pub fn from_version_and_extensions(version: &str, extensions: &str) -> Self {
        let (gl_major, gl_minor) = parse_gl_version(version);
        let has_arb_glsl = has_extension_token(extensions, "GL_ARB_shader_objects")
            && has_extension_token(extensions, "GL_ARB_vertex_shader")
            && has_extension_token(extensions, "GL_ARB_fragment_shader");
        let glsl_supported = (gl_major > 2) || (gl_major == 2 && gl_minor >= 1) || has_arb_glsl;

        let glsl_version = if !glsl_supported {
            0
        } else if gl_major > 3 || (gl_major == 3 && gl_minor >= 3) {
            330
        } else if gl_major == 3 && gl_minor == 2 {
            150
        } else if gl_major == 3 && gl_minor == 1 {
            140
        } else if gl_major == 3 {
            130
        } else {
            120
        };

        let fbo_supported = gl_major >= 3
            || has_extension_token(extensions, "GL_ARB_framebuffer_object")
            || has_extension_token(extensions, "GL_EXT_framebuffer_object");
        let hdr_float_supported = gl_major >= 3
            || has_extension_token(extensions, "GL_ARB_texture_float")
            || has_extension_token(extensions, "GL_ARB_color_buffer_float");

        Self {
            gl_major,
            gl_minor,
            glsl_version,
            glsl_supported,
            fbo_supported,
            hdr_float_supported,
        }
    }
}

/// Live `OpenGL2` feature toggles and tone-mapping parameters driven by `r_*` cvars.
#[expect(
    clippy::struct_excessive_bools,
    reason = "Gl2Settings mirrors independent renderergl2 feature cvars (r_hdr, bloom, r_sunShadows, pshadows, r_normalMapping, r_specularMapping, r_autoExposure)"
)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gl2Settings {
    /// Enable 16-bit HDR rendering and filmic tone-mapping (`r_hdr`).
    pub hdr: bool,
    /// Enable HDR bloom / bokeh bright-pass grading.
    pub bloom: bool,
    /// Enable cascaded directional sun shadow maps (`r_sunShadows`).
    pub sun_shadows: bool,
    /// Enable projected entity blob shadows (`r_pshadowDist > 0`).
    pub pshadows: bool,
    /// Enable tangent-space normal mapping (`r_normalMapping`).
    pub normal_mapping: bool,
    /// Enable specular / PBR reflectance lighting (`r_specularMapping`).
    pub specular_mapping: bool,
    /// Enable automatic HDR eye-adaptation exposure (`r_autoExposure`).
    pub auto_exposure: bool,
    /// Maximum projection distance for entity blob shadows (`r_pshadowDist`).
    pub pshadow_dist: f32,
    /// Baseline linear HDR tone-map exposure multiplier.
    pub tone_map_exposure: f32,
}

impl Default for Gl2Settings {
    fn default() -> Self {
        Self {
            hdr: true,
            bloom: true,
            sun_shadows: true,
            pshadows: true,
            normal_mapping: true,
            specular_mapping: true,
            auto_exposure: true,
            pshadow_dist: DEFAULT_PSHADOW_DIST,
            tone_map_exposure: 1.0,
        }
    }
}

impl Gl2Settings {
    /// Clamp numeric settings to safe finite bounds and reconcile `pshadows` with `pshadow_dist`.
    #[must_use]
    pub fn sanitized(self) -> Self {
        let pshadow_dist = if self.pshadow_dist.is_finite() {
            self.pshadow_dist.clamp(0.0, 2048.0)
        } else {
            DEFAULT_PSHADOW_DIST
        };
        let tone_map_exposure = if self.tone_map_exposure.is_finite() {
            self.tone_map_exposure.clamp(MIN_EXPOSURE, MAX_EXPOSURE)
        } else {
            1.0
        };
        Self {
            pshadows: self.pshadows && pshadow_dist > 0.0,
            pshadow_dist,
            tone_map_exposure,
            ..self
        }
    }

    /// Build the [`crate::gl2_vbo`] `LIGHTDEF_*` permutation mask for `LightAll` shaders.
    #[must_use]
    pub const fn lightall_variant_flags(self, kind: StageLightingKind) -> u32 {
        let mut flags = match kind {
            StageLightingKind::WorldLightmapped => LIGHTDEF_USE_LIGHTMAP,
            StageLightingKind::EntityLit => LIGHTDEF_USE_LIGHT_VECTOR,
            StageLightingKind::GenericUnlit => LIGHTDEF_USE_LIGHT_VERTEX,
        };
        if self.normal_mapping {
            flags |= LIGHTDEF_USE_NORMALMAP;
        }
        if self.specular_mapping {
            flags |= LIGHTDEF_USE_SPECULARMAP;
        }
        if self.sun_shadows && matches!(kind, StageLightingKind::WorldLightmapped) {
            flags |= LIGHTDEF_USE_SHADOWMAP;
        }
        flags
    }

    /// Translate settings into a [`PostProcessConfig`] for [`crate::gl2_fbo::plan_postprocess_frame`].
    #[must_use]
    pub fn to_post_process_config(self, capabilities: Gl2Capabilities) -> PostProcessConfig {
        let hdr_mode = if self.hdr && capabilities.hdr_float_supported {
            HdrMode::Hdr16F
        } else {
            HdrMode::Ldr8Bit
        };
        let bokeh = if self.hdr && self.bloom {
            BokehMode::Enabled
        } else {
            BokehMode::Disabled
        };
        PostProcessConfig {
            hdr: hdr_mode,
            ssao: SsaoMode::Disabled,
            sun_rays: SunRaysMode::Disabled,
            bokeh,
            ..PostProcessConfig::default()
        }
    }
}

/// Classification of a 3D shader stage evaluated by [`Gl2FramePipeline`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum StageLightingKind {
    /// Opaque lightmapped BSP world or inline brush surface.
    WorldLightmapped,
    /// Lit 3D model surface (for example an MD3 entity lit by the BSP lightgrid).
    EntityLit,
    /// Unlit, translucent, or additive effect surface.
    GenericUnlit,
}

/// Whether a 3D draw stage lies inside a BSP volumetric fog volume.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum StageFogMode {
    /// Surface is outside any fog volume.
    #[default]
    None,
    /// Surface is affected by a BSP fog volume.
    Fogged,
}

/// Visible entity volume submitted for projected blob shadow (`pshadow`) calculation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityShadowCaster {
    /// World-space center of the entity.
    pub origin: [f32; 3],
    /// Entity bounding sphere radius in world units.
    pub radius: f32,
    /// Direction from the entity toward its dominant light source.
    pub light_dir: [f32; 3],
}

/// Diagnostic snapshot of the last frame prepared by [`Gl2FramePipeline`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Gl2FrameSummary {
    /// Backend requested by `cl_renderer`.
    pub requested_backend: RendererBackend,
    /// Backend actually executed after checking [`Gl2Capabilities`].
    pub effective_backend: RendererBackend,
    /// `true` when `OpenGl2` was requested but fell back to `OpenGl1` due to missing GLSL support.
    pub fell_back_to_gl1: bool,
    /// Number of GLSL shader permutations stored in [`GlslProgramCache`].
    pub cached_glsl_programs: usize,
    /// Number of directional sun shadow cascades built for this frame.
    pub sun_cascade_count: usize,
    /// Number of projected entity blob shadows built for this frame.
    pub pshadow_count: usize,
    /// Number of scheduled post-processing passes in the frame graph.
    pub post_pass_count: usize,
    /// Active linear HDR tone-mapping exposure multiplier.
    pub exposure: f32,
    /// Active bloom strength scalar (`0.0` when bloom or HDR is disabled).
    pub bloom_strength: f32,
    /// Number of 3D shader stages graded through the GL2 lighting/tone-map path.
    pub graded_stages: usize,
    /// Whether a GL2 post-pass grading quad was emitted via [`GlStateTracker`].
    pub post_pass_applied: bool,
}

/// Live `OpenGL2` frame pipeline managing GLSL shader caching, cascaded sun shadows,
/// projected entity pshadows, HDR auto-exposure, and post-processing state.
#[derive(Clone, Debug)]
pub struct Gl2FramePipeline {
    requested_backend: RendererBackend,
    capabilities: Gl2Capabilities,
    settings: Gl2Settings,
    glsl_cache: GlslProgramCache,
    fbo_registry: FboRegistry,
    fbo_hdr_mode: HdrMode,
    post_config: PostProcessConfig,
    auto_exposure: AutoExposureState,
    cascade_config: CascadeSplitConfig,
    sun_direction: [f32; 3],
    sun_cascades: Vec<SunCascade>,
    pshadows: Vec<PShadowSpec>,
    post_passes: Vec<PostProcessPass>,
    current_exposure: f32,
    bloom_strength: f32,
    luminance_samples: Vec<[f32; 3]>,
    last_frame_time_ms: Option<i32>,
    active_program: Option<GlslProgramKey>,
    summary: Gl2FrameSummary,
}

impl Default for Gl2FramePipeline {
    fn default() -> Self {
        Self::new()
    }
}

impl Gl2FramePipeline {
    /// Create a new GL2 frame pipeline defaulting to [`RendererBackend::OpenGl1`]
    /// with modern default capabilities ready for activation.
    #[must_use]
    pub fn new() -> Self {
        let capabilities = Gl2Capabilities::modern_default();
        let settings = Gl2Settings::default();
        let post_config = settings.to_post_process_config(capabilities);
        let glsl_version = capabilities.glsl_version.max(120);
        Self {
            requested_backend: RendererBackend::OpenGl1,
            capabilities,
            settings,
            glsl_cache: GlslProgramCache::new(glsl_version),
            fbo_registry: FboRegistry::new(),
            fbo_hdr_mode: post_config.hdr,
            post_config,
            auto_exposure: AutoExposureState::with_initial_luminance(FALLBACK_SCENE_LUM, 1.5),
            cascade_config: CascadeSplitConfig::default(),
            sun_direction: DEFAULT_SUN_DIRECTION,
            sun_cascades: Vec::new(),
            pshadows: Vec::new(),
            post_passes: Vec::new(),
            current_exposure: 1.0,
            bloom_strength: 0.0,
            luminance_samples: Vec::with_capacity(64),
            last_frame_time_ms: None,
            active_program: None,
            summary: Gl2FrameSummary {
                requested_backend: RendererBackend::OpenGl1,
                effective_backend: RendererBackend::OpenGl1,
                exposure: 1.0,
                ..Gl2FrameSummary::default()
            },
        }
    }

    /// Requested backend (`cl_renderer`).
    #[must_use]
    pub const fn requested_backend(&self) -> RendererBackend {
        self.requested_backend
    }

    /// Effective backend after checking [`Gl2Capabilities::glsl_supported`].
    #[must_use]
    pub const fn effective_backend(&self) -> RendererBackend {
        if self.requested_backend.is_opengl2() && self.capabilities.glsl_supported {
            RendererBackend::OpenGl2
        } else {
            RendererBackend::OpenGl1
        }
    }

    /// Returns `true` when `OpenGl2` is both requested and supported by the active GL context.
    #[must_use]
    pub const fn is_gl2_active(&self) -> bool {
        self.effective_backend().is_opengl2()
    }

    /// Returns `true` when `OpenGl2` was requested but fell back to `OpenGl1`.
    #[must_use]
    pub const fn is_fallback_active(&self) -> bool {
        self.requested_backend.is_opengl2() && !self.capabilities.glsl_supported
    }

    /// Detected OpenGL 2.1+ / GLSL capabilities.
    #[must_use]
    pub const fn capabilities(&self) -> Gl2Capabilities {
        self.capabilities
    }

    /// Current live [`Gl2Settings`].
    #[must_use]
    pub const fn settings(&self) -> Gl2Settings {
        self.settings
    }

    /// Active directional sun vector pointing toward the sun.
    #[must_use]
    pub const fn sun_direction(&self) -> [f32; 3] {
        self.sun_direction
    }

    /// Access the GLSL program permutation cache.
    #[must_use]
    pub const fn glsl_cache(&self) -> &GlslProgramCache {
        &self.glsl_cache
    }

    /// Access the active GL2 FBO registry.
    #[must_use]
    pub const fn fbo_registry(&self) -> &FboRegistry {
        &self.fbo_registry
    }

    /// Most recently computed directional sun shadow cascades.
    #[must_use]
    pub fn sun_cascades(&self) -> &[SunCascade] {
        &self.sun_cascades
    }

    /// Most recently computed projected entity blob shadows.
    #[must_use]
    pub fn pshadows(&self) -> &[PShadowSpec] {
        &self.pshadows
    }

    /// Most recently planned HDR/post-processing frame graph.
    #[must_use]
    pub fn post_passes(&self) -> &[PostProcessPass] {
        &self.post_passes
    }

    /// Most recently selected GLSL program key.
    #[must_use]
    pub const fn active_program(&self) -> Option<GlslProgramKey> {
        self.active_program
    }

    /// Active linear HDR exposure multiplier.
    #[must_use]
    pub const fn current_exposure(&self) -> f32 {
        self.current_exposure
    }

    /// Active HDR bloom intensity scalar.
    #[must_use]
    pub const fn bloom_strength(&self) -> f32 {
        self.bloom_strength
    }

    /// Last per-frame diagnostic summary.
    #[must_use]
    pub const fn last_frame_summary(&self) -> Gl2FrameSummary {
        self.summary
    }

    /// Switch requested renderer backend (`OpenGl1` <-> `OpenGl2`) and return the effective backend.
    ///
    /// When switching to `OpenGl2` on a GLSL-capable context, immediately synthesizes and caches
    /// the core GLSL shader families (`Generic`, `LightAll`, `ShadowFill`, `PShadow`, `ToneMap`,
    /// `Bokeh`). When GLSL is unavailable, gracefully falls back to `OpenGl1`.
    pub fn set_backend(&mut self, backend: RendererBackend) -> RendererBackend {
        self.requested_backend = backend;
        if self.is_gl2_active() {
            let target_ver = self.capabilities.glsl_version.max(120);
            if self.glsl_cache.glsl_version() != target_ver {
                self.glsl_cache = GlslProgramCache::new(target_ver);
            }
            let _ = self.warm_core_programs();
        } else {
            self.clear_frame_outputs();
        }
        self.refresh_summary_header();
        self.effective_backend()
    }

    /// Update probed GL 2.1+ / GLSL capabilities, triggering automatic fallback to `OpenGl1`
    /// if the context does not support GLSL.
    pub fn set_capabilities(&mut self, capabilities: Gl2Capabilities) {
        self.capabilities = capabilities;
        self.post_config = self.settings.to_post_process_config(self.capabilities);

        if self.capabilities.glsl_supported {
            let target_ver = self.capabilities.glsl_version.max(120);
            if self.glsl_cache.glsl_version() != target_ver {
                self.glsl_cache = GlslProgramCache::new(target_ver);
            }
            if self.requested_backend.is_opengl2() {
                let _ = self.warm_core_programs();
            }
        } else {
            self.glsl_cache.clear();
            self.clear_frame_outputs();
        }
        self.refresh_summary_header();
    }

    /// Apply updated [`Gl2Settings`] from live cvars.
    pub fn set_settings(&mut self, settings: Gl2Settings) {
        let sanitized = settings.sanitized();
        if self.settings == sanitized {
            return;
        }
        self.settings = sanitized;
        self.post_config = self.settings.to_post_process_config(self.capabilities);
        if self.is_gl2_active() {
            let _ = self.warm_core_programs();
        }
        self.refresh_summary_header();
    }

    /// Set the directional sun vector (normalized internally; ignored if degenerate/non-finite).
    pub fn set_sun_direction(&mut self, dir: [f32; 3]) {
        if let Some(unit) = normalize_vec3(dir) {
            self.sun_direction = unit;
        }
    }

    /// Synthesize and cache the core GL2 GLSL shader families (`Generic`, `LightAll`,
    /// `ShadowFill`, `PShadow`, `ToneMap`, `Bokeh`).
    ///
    /// Returns the total number of cached shader permutations, or `0` if GL2 is inactive.
    pub fn warm_core_programs(&mut self) -> usize {
        if !self.is_gl2_active() {
            return 0;
        }
        let world_light_flags = self
            .settings
            .lightall_variant_flags(StageLightingKind::WorldLightmapped);
        let entity_light_flags = self
            .settings
            .lightall_variant_flags(StageLightingKind::EntityLit);

        let _ = self
            .glsl_cache
            .get_or_synthesize(GlslProgramFamily::Generic, 0);
        let _ = self.glsl_cache.get_or_synthesize(
            GlslProgramFamily::Generic,
            GENERICDEF_USE_TCGEN_AND_TCMOD | GENERICDEF_USE_RGBAGEN,
        );
        let _ = self
            .glsl_cache
            .get_or_synthesize(GlslProgramFamily::LightAll, world_light_flags);
        let _ = self
            .glsl_cache
            .get_or_synthesize(GlslProgramFamily::LightAll, entity_light_flags);
        let _ = self
            .glsl_cache
            .get_or_synthesize(GlslProgramFamily::ShadowFill, 0);
        let _ = self.glsl_cache.get_or_synthesize(
            GlslProgramFamily::ShadowFill,
            SHADOWMAPDEF_USE_VERTEX_ANIMATION,
        );
        let _ = self
            .glsl_cache
            .get_or_synthesize(GlslProgramFamily::PShadow, 0);
        let _ = self
            .glsl_cache
            .get_or_synthesize(GlslProgramFamily::ToneMap, 0);
        let _ = self
            .glsl_cache
            .get_or_synthesize(GlslProgramFamily::Bokeh, 0);
        self.glsl_cache.len()
    }

    /// Fetch or synthesize a GLSL shader program from [`GlslProgramCache`], returning `None`
    /// when `OpenGl2` is inactive or GLSL is unsupported.
    pub fn get_or_synthesize_program(
        &mut self,
        family: GlslProgramFamily,
        variant_flags: u32,
    ) -> Option<&GlslShaderSource> {
        if !self.is_gl2_active() {
            return None;
        }
        Some(self.glsl_cache.get_or_synthesize(family, variant_flags))
    }

    /// Look up a previously cached GLSL shader program without modifying cache stats.
    #[must_use]
    pub fn cached_program(
        &self,
        family: GlslProgramFamily,
        variant_flags: u32,
    ) -> Option<&GlslShaderSource> {
        self.glsl_cache.get(family, variant_flags)
    }

    /// Prepare all per-frame GL2 state for a 3D camera view:
    /// - Re-allocates standard FBO descriptors on viewport/HDR mode change
    /// - Computes cascaded sun shadow matrices (`gl2_shadows::compute_sun_cascades`)
    /// - Computes projected entity blob shadows (`gl2_shadows::build_pshadow_projection`)
    /// - Updates HDR auto-exposure, bloom strength, and post-processing pass graph (`gl2_fbo`)
    pub fn begin_3d_frame(
        &mut self,
        view: &ViewParms,
        time_ms: i32,
        casters: &[EntityShadowCaster],
    ) -> Gl2FrameSummary {
        if !self.is_gl2_active() {
            self.clear_frame_outputs();
            self.refresh_summary_header();
            return self.summary;
        }

        let width = u32::try_from(view.viewport_width.max(1)).unwrap_or(1);
        let height = u32::try_from(view.viewport_height.max(1)).unwrap_or(1);
        self.ensure_standard_fbos(width, height);
        self.update_sun_cascades(view);
        self.update_entity_pshadows(view.or.origin, casters);
        self.update_hdr_and_post_passes(time_ms);

        self.summary = Gl2FrameSummary {
            requested_backend: self.requested_backend,
            effective_backend: self.effective_backend(),
            fell_back_to_gl1: self.is_fallback_active(),
            cached_glsl_programs: self.glsl_cache.len(),
            sun_cascade_count: self.sun_cascades.len(),
            pshadow_count: self.pshadows.len(),
            post_pass_count: self.post_passes.len(),
            exposure: self.current_exposure,
            bloom_strength: self.bloom_strength,
            graded_stages: 0,
            post_pass_applied: false,
        };
        self.summary
    }

    /// Select and cache the appropriate GLSL shader program for a 3D draw stage.
    pub fn select_stage_program(
        &mut self,
        kind: StageLightingKind,
        fog: StageFogMode,
    ) -> Option<GlslProgramKey> {
        if !self.is_gl2_active() {
            self.active_program = None;
            return None;
        }
        let (family, flags) = match kind {
            StageLightingKind::WorldLightmapped | StageLightingKind::EntityLit => (
                GlslProgramFamily::LightAll,
                self.settings.lightall_variant_flags(kind),
            ),
            StageLightingKind::GenericUnlit => {
                let mut f = GENERICDEF_USE_TCGEN_AND_TCMOD | GENERICDEF_USE_RGBAGEN;
                if fog == StageFogMode::Fogged {
                    f |= GENERICDEF_USE_FOG;
                }
                (GlslProgramFamily::Generic, f)
            }
        };
        let _ = self.glsl_cache.get_or_synthesize(family, flags);
        let key = GlslProgramKey {
            family,
            variant_flags: flags,
        };
        self.active_program = Some(key);
        self.summary.cached_glsl_programs = self.glsl_cache.len();
        Some(key)
    }

    /// Apply live GL2 per-stage PBR specular/normal lighting, projected entity shadow attenuation,
    /// and HDR filmic tone-mapping onto tessellated vertex colors.
    ///
    /// No-ops immediately when `OpenGl2` is inactive (including automatic `OpenGl1` fallback).
    #[expect(
        clippy::too_many_arguments,
        reason = "stage grading operates directly on tessellated geometry, lighting vectors, and output colors"
    )]
    pub fn grade_stage_colors(
        &mut self,
        kind: StageLightingKind,
        fog: StageFogMode,
        positions: &[[f32; 3]],
        normals: &[[f32; 3]],
        view_org: [f32; 3],
        light_dir: [f32; 3],
        light_color: [f32; 3],
        stage_colors: &mut [[u8; 4]],
    ) {
        if !self.is_gl2_active() || stage_colors.is_empty() {
            return;
        }
        let _ = self.select_stage_program(kind, fog);

        let effective_light_dir = normalize_vec3(light_dir).unwrap_or(self.sun_direction);
        let apply_pbr = kind != StageLightingKind::GenericUnlit
            && (self.settings.normal_mapping || self.settings.specular_mapping);
        let apply_pshadow =
            kind == StageLightingKind::WorldLightmapped && !self.pshadows.is_empty();
        let apply_hdr = self.settings.hdr;
        let exposure = self.current_exposure;

        let vert_count = stage_colors.len().min(positions.len());
        let sample_stride = (vert_count / 4).max(1);

        for idx in 0..vert_count {
            let src = stage_colors[idx];
            let mut lin = [
                srgb_to_linear(u8_to_unit_f32(src[0])),
                srgb_to_linear(u8_to_unit_f32(src[1])),
                srgb_to_linear(u8_to_unit_f32(src[2])),
            ];

            if apply_pbr && let Some(&normal) = normals.get(idx) {
                let view_dir = vec3_sub(view_org, positions[idx]);
                lin = apply_pbr_stage_lift(
                    lin,
                    normal,
                    view_dir,
                    effective_light_dir,
                    light_color,
                    self.settings,
                );
            }

            if apply_pshadow && self.point_in_any_pshadow(positions[idx]) {
                lin = [
                    lin[0] * PSHADOW_ATTENUATION,
                    lin[1] * PSHADOW_ATTENUATION,
                    lin[2] * PSHADOW_ATTENUATION,
                ];
            }

            if idx % sample_stride == 0 && self.luminance_samples.len() < 512 {
                self.luminance_samples.push(lin);
            }

            if apply_hdr {
                let mapped = compute_filmic_tonemap(lin, exposure * 2.2, HDR_FILMIC_WHITE_POINT);
                lin = mapped;
            }

            stage_colors[idx] = [
                unit_f32_to_u8(linear_to_srgb(lin[0])),
                unit_f32_to_u8(linear_to_srgb(lin[1])),
                unit_f32_to_u8(linear_to_srgb(lin[2])),
                src[3],
            ];
        }

        self.summary.graded_stages = self.summary.graded_stages.saturating_add(1);
    }

    /// Execute the GL2 post-processing bloom/grading pass through [`GlStateTracker`].
    ///
    /// Returns `true` if a post-pass draw was submitted, or `false` if GL2 / HDR / bloom is
    /// inactive or fell back to `OpenGl1`.
    pub fn apply_post_pass<G: GlApi>(
        &mut self,
        gl: &mut GlStateTracker<G>,
        white_tex_id: u32,
        vid_width: i32,
        vid_height: i32,
    ) -> bool {
        if !self.is_gl2_active()
            || !self.settings.hdr
            || !self.settings.bloom
            || self.bloom_strength <= 1.0e-4
            || vid_width <= 0
            || vid_height <= 0
        {
            return false;
        }

        let _ = self
            .glsl_cache
            .get_or_synthesize(GlslProgramFamily::ToneMap, 0);
        let _ = self
            .glsl_cache
            .get_or_synthesize(GlslProgramFamily::Bokeh, 0);
        self.active_program = Some(GlslProgramKey {
            family: GlslProgramFamily::ToneMap,
            variant_flags: 0,
        });

        let w = i32_to_f32(vid_width);
        let h = i32_to_f32(vid_height);
        let alpha = unit_f32_to_u8((self.bloom_strength * 0.18).clamp(0.0, 0.08));
        if alpha == 0 {
            return false;
        }

        gl.set_2d_view(vid_width, vid_height);
        let xyz = [[0.0, 0.0, 0.0], [w, 0.0, 0.0], [w, h, 0.0], [0.0, h, 0.0]];
        let uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let colors = [[255, 248, 240, alpha]; 4];
        let indices = [3_u32, 0, 2, 2, 0, 1];
        let state_bits = GLS_SRCBLEND_SRC_ALPHA | GLS_DSTBLEND_ONE | GLS_DEPTHTEST_DISABLE;
        gl.draw_single_stage(
            state_bits,
            CullType::TwoSided,
            white_tex_id,
            &xyz,
            &uv,
            &colors,
            &indices,
        );

        self.summary.cached_glsl_programs = self.glsl_cache.len();
        self.summary.post_pass_applied = true;
        true
    }

    fn ensure_standard_fbos(&mut self, width: u32, height: u32) {
        if !self.capabilities.fbo_supported {
            self.fbo_registry = FboRegistry::new();
            return;
        }
        let desired_hdr = self.post_config.hdr;
        let current_size = self.fbo_registry.viewport_size();
        if current_size == (width, height)
            && self.fbo_hdr_mode == desired_hdr
            && self.fbo_registry.standard().is_some()
        {
            return;
        }
        if let Ok(registry) = FboRegistry::init_standard_fbos(width, height, 0, desired_hdr) {
            self.fbo_registry = registry;
            self.fbo_hdr_mode = desired_hdr;
        }
    }

    fn update_sun_cascades(&mut self, view: &ViewParms) {
        if !self.settings.sun_shadows {
            self.sun_cascades.clear();
            return;
        }
        let _ = self
            .glsl_cache
            .get_or_synthesize(GlslProgramFamily::ShadowFill, 0);
        let far_z = if view.z_far.is_finite() {
            view.z_far.clamp(256.0, 4096.0)
        } else {
            3072.0
        };
        let cfg = CascadeSplitConfig {
            far_z,
            ..self.cascade_config
        };
        self.sun_cascades = compute_sun_cascades(
            view.or.origin,
            view.or.axis,
            view.fov_x,
            view.fov_y,
            self.sun_direction,
            &cfg,
        );
    }

    fn update_entity_pshadows(&mut self, camera_origin: [f32; 3], casters: &[EntityShadowCaster]) {
        self.pshadows.clear();
        if !self.settings.pshadows || self.settings.pshadow_dist <= 0.0 || casters.is_empty() {
            return;
        }

        let mut ranked: Vec<(f32, &EntityShadowCaster)> = casters
            .iter()
            .filter_map(|caster| {
                let d = vec3_sub(caster.origin, camera_origin);
                let dist_sq = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
                dist_sq.is_finite().then_some((dist_sq, caster))
            })
            .collect();
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));

        let max_dist = self.settings.pshadow_dist;
        for (_, caster) in ranked.into_iter().take(MAX_FRAME_PSHADOWS) {
            let light_dir = normalize_vec3(caster.light_dir).unwrap_or(self.sun_direction);
            if let Some(spec) =
                build_pshadow_projection(caster.origin, caster.radius, light_dir, max_dist)
            {
                self.pshadows.push(spec);
            }
        }
        if !self.pshadows.is_empty() {
            let _ = self
                .glsl_cache
                .get_or_synthesize(GlslProgramFamily::PShadow, 0);
        }
    }

    fn update_hdr_and_post_passes(&mut self, time_ms: i32) {
        let dt_secs = self.last_frame_time_ms.map_or(1.0 / 60.0, |prev| {
            let delta_ms = time_ms.saturating_sub(prev).max(0);
            let secs = f64::from(delta_ms) * 0.001;
            #[expect(
                clippy::as_conversions,
                clippy::cast_possible_truncation,
                reason = "delta seconds is clamped to [0.0, 0.25] before narrowing to f32"
            )]
            {
                secs.clamp(0.0, f64::from(MAX_ADAPT_DT_SECS)) as f32
            }
        });
        self.last_frame_time_ms = Some(time_ms);

        let scene_lum = if self.luminance_samples.is_empty() {
            FALLBACK_SCENE_LUM
        } else {
            compute_luminance_log_average(&self.luminance_samples)
        };
        self.luminance_samples.clear();

        if self.settings.hdr {
            let _ = self
                .glsl_cache
                .get_or_synthesize(GlslProgramFamily::ToneMap, 0);
            if self.settings.auto_exposure {
                let adapted =
                    self.auto_exposure
                        .update_exposure(scene_lum, dt_secs, &self.post_config);
                self.current_exposure = (adapted * 4.0 * self.settings.tone_map_exposure)
                    .clamp(MIN_EXPOSURE, MAX_EXPOSURE);
            } else {
                self.current_exposure = self.settings.tone_map_exposure;
            }
            if self.settings.bloom {
                let _ = self
                    .glsl_cache
                    .get_or_synthesize(GlslProgramFamily::Bokeh, 0);
                self.bloom_strength = (self.current_exposure * 0.12).clamp(0.02, 0.25);
            } else {
                self.bloom_strength = 0.0;
            }
        } else {
            self.current_exposure = 1.0;
            self.bloom_strength = 0.0;
        }

        self.post_passes = plan_postprocess_frame(
            &self.fbo_registry,
            &self.post_config,
            self.current_exposure,
            None,
        );
    }

    fn point_in_any_pshadow(&self, point: [f32; 3]) -> bool {
        self.pshadows.iter().any(|spec| spec.contains_point(point))
    }

    fn clear_frame_outputs(&mut self) {
        self.sun_cascades.clear();
        self.pshadows.clear();
        self.post_passes.clear();
        self.luminance_samples.clear();
        self.current_exposure = 1.0;
        self.bloom_strength = 0.0;
        self.active_program = None;
    }

    fn refresh_summary_header(&mut self) {
        self.summary.requested_backend = self.requested_backend;
        self.summary.effective_backend = self.effective_backend();
        self.summary.fell_back_to_gl1 = self.is_fallback_active();
        self.summary.cached_glsl_programs = self.glsl_cache.len();
        self.summary.sun_cascade_count = self.sun_cascades.len();
        self.summary.pshadow_count = self.pshadows.len();
        self.summary.post_pass_count = self.post_passes.len();
        self.summary.exposure = self.current_exposure;
        self.summary.bloom_strength = self.bloom_strength;
    }
}

fn apply_pbr_stage_lift(
    albedo: [f32; 3],
    normal: [f32; 3],
    view_dir: [f32; 3],
    light_dir: [f32; 3],
    light_color: [f32; 3],
    settings: Gl2Settings,
) -> [f32; 3] {
    let mat = PbrMaterial {
        albedo,
        roughness: if settings.specular_mapping {
            0.42
        } else {
            0.85
        },
        metallic: 0.0,
        reflectance: if settings.specular_mapping { 0.5 } else { 0.25 },
    };
    let direct = evaluate_pbr_direct(normal, view_dir, light_dir, light_color, &mat);
    let lift_scale = match (settings.normal_mapping, settings.specular_mapping) {
        (true, true) => 0.35,
        (true, false) => 0.18,
        (false, true) => 0.25,
        (false, false) => 0.0,
    };
    [
        (albedo[0] + direct[0] * lift_scale).max(0.0),
        (albedo[1] + direct[1] * lift_scale).max(0.0),
        (albedo[2] + direct[2] * lift_scale).max(0.0),
    ]
}

fn parse_gl_version(version: &str) -> (u32, u32) {
    let token = version.split_whitespace().next().unwrap_or("");
    let mut parts = token.split('.');
    let major = parts
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let minor = parts
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    (major, minor)
}

fn has_extension_token(extensions: &str, name: &str) -> bool {
    extensions.split_whitespace().any(|tok| tok == name)
}

fn normalize_vec3(v: [f32; 3]) -> Option<[f32; 3]> {
    if !v[0].is_finite() || !v[1].is_finite() || !v[2].is_finite() {
        return None;
    }
    let len_sq = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if !len_sq.is_finite() || len_sq <= 1.0e-12 {
        return None;
    }
    let inv = 1.0 / len_sq.sqrt();
    Some([v[0] * inv, v[1] * inv, v[2] * inv])
}

fn vec3_sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn u8_to_unit_f32(v: u8) -> f32 {
    f32::from(v) / 255.0
}

fn unit_f32_to_u8(v: f32) -> u8 {
    if !v.is_finite() || v <= 0.0 {
        return 0;
    }
    let scaled = (v.clamp(0.0, 1.0) * 255.0).round();
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "scaled is finite and clamped to [0.0, 255.0] before u8 conversion"
    )]
    {
        scaled as u8
    }
}

fn i32_to_f32(value: i32) -> f32 {
    let clamped = i16::try_from(value).unwrap_or(if value < 0 { i16::MIN } else { i16::MAX });
    f32::from(clamped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frustum::{rotate_for_viewer, setup_projection};
    use crate::gl_state::{GlCall, MockGl};
    use crate::renderer::Q3Renderer;
    use crate::types::{RefDef, RefExport, StereoFrame};

    fn test_view() -> ViewParms {
        let mut view = ViewParms {
            viewport_x: 0,
            viewport_y: 0,
            viewport_width: 1280,
            viewport_height: 720,
            fov_x: 90.0,
            fov_y: 74.0,
            z_far: 2048.0,
            ..ViewParms::default()
        };
        view.or.origin = [0.0, 0.0, 64.0];
        view.or.axis = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        rotate_for_viewer(&mut view);
        setup_projection(&mut view, 4.0);
        view
    }

    #[test]
    fn switching_backend_synthesizes_valid_glsl_shaders() {
        let mut pipeline = Gl2FramePipeline::new();
        assert_eq!(
            pipeline.requested_backend(),
            RendererBackend::OpenGl1,
            "pipeline should default to OpenGl1"
        );
        assert!(
            !pipeline.is_gl2_active(),
            "GL2 must be inactive while OpenGl1 is selected"
        );

        let effective = pipeline.set_backend(RendererBackend::OpenGl2);
        assert_eq!(effective, RendererBackend::OpenGl2);
        assert!(pipeline.is_gl2_active(), "GL2 should be active");
        assert!(
            !pipeline.is_fallback_active(),
            "modern default capabilities should not trigger fallback"
        );

        let core_families = [
            (GlslProgramFamily::Generic, 0),
            (
                GlslProgramFamily::LightAll,
                pipeline
                    .settings()
                    .lightall_variant_flags(StageLightingKind::WorldLightmapped),
            ),
            (GlslProgramFamily::ShadowFill, 0),
            (GlslProgramFamily::PShadow, 0),
            (GlslProgramFamily::ToneMap, 0),
            (GlslProgramFamily::Bokeh, 0),
        ];
        for (family, flags) in core_families {
            let Some(shader) = pipeline.cached_program(family, flags) else {
                panic!("expected cached GLSL program for {family:?} ({flags:#x})");
            };
            assert!(
                shader.vertex_source.contains("#version ") && shader.vertex_source.contains("main"),
                "vertex shader for {family:?} must contain #version and main()"
            );
            assert!(
                shader.fragment_source.contains("#version ")
                    && shader.fragment_source.contains("main"),
                "fragment shader for {family:?} must contain #version and main()"
            );
            assert!(
                !shader.uniforms.is_empty(),
                "uniform manifest for {family:?} must not be empty"
            );
        }

        // Switching back to OpenGl1 cleanly disables GL2 active state without panics.
        let back = pipeline.set_backend(RendererBackend::OpenGl1);
        assert_eq!(back, RendererBackend::OpenGl1);
        assert!(!pipeline.is_gl2_active(), "GL2 must deactivate on OpenGl1");
    }

    #[test]
    fn frame_pipeline_builds_cascades_pshadows_and_hdr_tonemap() {
        let mut pipeline = Gl2FramePipeline::new();
        pipeline.set_backend(RendererBackend::OpenGl2);
        let view = test_view();
        let casters = [
            EntityShadowCaster {
                origin: [160.0, 0.0, 32.0],
                radius: 24.0,
                light_dir: [0.2, 0.1, 0.97],
            },
            EntityShadowCaster {
                origin: [320.0, -48.0, 40.0],
                radius: 30.0,
                light_dir: [0.0, 0.0, 1.0],
            },
        ];

        let summary = pipeline.begin_3d_frame(&view, 1000, &casters);
        assert_eq!(summary.effective_backend, RendererBackend::OpenGl2);
        assert!(!summary.fell_back_to_gl1, "should not fall back on GL 3.3");
        assert_eq!(
            summary.sun_cascade_count, 3,
            "default cascade config produces 3 sun cascades"
        );
        assert_eq!(
            summary.pshadow_count, 2,
            "both visible MD3 casters should produce PShadowSpecs"
        );
        assert!(
            summary.post_pass_count >= 3,
            "HDR post-process graph should schedule CalcLevels4x, AutoExposureUpdate, ToneMap, FinalBlit"
        );
        assert!(
            summary.exposure.is_finite() && summary.exposure > 0.0,
            "HDR exposure must be finite and positive"
        );
        assert!(
            summary.bloom_strength > 0.0,
            "bloom strength should be positive when HDR + bloom are enabled"
        );

        // Verify per-stage PBR + pshadow + HDR grading runs cleanly and modulates vertex colors.
        let positions = [[160.0, 0.0, 8.0], [800.0, 800.0, 8.0]];
        let normals = [[0.0, 0.0, 1.0], [0.0, 0.0, 1.0]];
        let mut colors = [[200, 190, 180, 255], [200, 190, 180, 255]];
        pipeline.grade_stage_colors(
            StageLightingKind::WorldLightmapped,
            StageFogMode::None,
            &positions,
            &normals,
            view.or.origin,
            pipeline.sun_direction(),
            [1.0, 0.98, 0.95],
            &mut colors,
        );
        assert!(
            colors[0][0] < colors[1][0],
            "vertex directly beneath entity pshadow ({:?}) should be darker than unshadowed vertex ({:?})",
            colors[0],
            colors[1]
        );
        assert_eq!(colors[0][3], 255, "alpha channel must remain untouched");

        // Verify post-pass overlay emits cleanly via GlStateTracker<MockGl>.
        let mut tracker = GlStateTracker::new(MockGl::new());
        tracker.set_default_state();
        tracker.gl_mut().clear_calls();
        let applied = pipeline.apply_post_pass(&mut tracker, 1, 1280, 720);
        assert!(
            applied,
            "post-pass should apply when GL2 + HDR + bloom are active"
        );
        assert!(
            tracker
                .gl()
                .calls()
                .iter()
                .any(|call| matches!(call, GlCall::DrawArraysStage { .. })),
            "post-pass must submit a full-viewport draw through GlStateTracker"
        );
    }

    #[test]
    fn falls_back_gracefully_when_glsl_is_unavailable() {
        let legacy_driver = GlDriverInfo {
            vendor: "LegacyVendor".to_owned(),
            renderer: "FixedFunction 1.3".to_owned(),
            version: "1.3.0".to_owned(),
            extensions: "GL_ARB_multitexture".to_owned(),
            max_texture_size: 1024,
            max_texture_units: 2,
        };
        let caps = Gl2Capabilities::from_driver_info(&legacy_driver);
        assert!(
            !caps.glsl_supported,
            "OpenGL 1.3 without ARB shader extensions must not report GLSL support"
        );
        assert_eq!(caps.glsl_version, 0);

        let mut pipeline = Gl2FramePipeline::new();
        pipeline.set_capabilities(caps);
        let effective = pipeline.set_backend(RendererBackend::OpenGl2);
        assert_eq!(effective, RendererBackend::OpenGl1);
        assert!(
            pipeline.is_fallback_active(),
            "fallback flag must be set when OpenGl2 is requested without GLSL"
        );
        assert!(
            pipeline
                .get_or_synthesize_program(GlslProgramFamily::LightAll, 0)
                .is_none(),
            "shader synthesis must not activate under GL1 fallback"
        );

        let view = test_view();
        let casters = [EntityShadowCaster {
            origin: [120.0, 0.0, 32.0],
            radius: 20.0,
            light_dir: [0.0, 0.0, 1.0],
        }];
        let summary = pipeline.begin_3d_frame(&view, 2000, &casters);
        assert_eq!(summary.effective_backend, RendererBackend::OpenGl1);
        assert!(summary.fell_back_to_gl1, "summary must record GL1 fallback");
        assert_eq!(summary.sun_cascade_count, 0);
        assert_eq!(summary.pshadow_count, 0);
        assert_eq!(summary.post_pass_count, 0);

        // Grading and post-pass must leave colors and GL calls untouched under fallback.
        let mut colors = [[120, 130, 140, 255]];
        pipeline.grade_stage_colors(
            StageLightingKind::WorldLightmapped,
            StageFogMode::None,
            &[[0.0, 0.0, 0.0]],
            &[[0.0, 0.0, 1.0]],
            view.or.origin,
            DEFAULT_SUN_DIRECTION,
            [1.0, 1.0, 1.0],
            &mut colors,
        );
        assert_eq!(
            colors,
            [[120, 130, 140, 255]],
            "GL1 fallback must preserve vertex colors untouched"
        );

        let mut tracker = GlStateTracker::new(MockGl::new());
        tracker.gl_mut().clear_calls();
        assert!(
            !pipeline.apply_post_pass(&mut tracker, 1, 640, 480),
            "post-pass must be skipped under GL1 fallback"
        );
        assert!(
            tracker.gl().calls().is_empty(),
            "post-pass fallback must emit zero GL calls"
        );
    }

    #[test]
    fn renderer_integration_switches_backends_and_runs_3d_frame() {
        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        assert_eq!(renderer.renderer_backend(), RendererBackend::OpenGl1);
        assert_eq!(
            renderer.gl_config().renderer_string,
            "ioq3-renderer (Rust GL1)"
        );

        renderer.set_renderer_backend(RendererBackend::OpenGl2);
        assert_eq!(renderer.renderer_backend(), RendererBackend::OpenGl2);
        assert_eq!(
            renderer.effective_renderer_backend(),
            RendererBackend::OpenGl2
        );
        assert_eq!(
            renderer.gl_config().renderer_string,
            "ioq3-renderer (Rust GL2)"
        );
        assert!(
            !renderer.gl2_pipeline().glsl_cache().is_empty(),
            "enabling OpenGl2 on Q3Renderer must warm GLSL cache"
        );

        renderer.begin_frame(StereoFrame::Center);
        let refdef = RefDef {
            x: 0,
            y: 0,
            width: 640,
            height: 480,
            fov_x: 90.0,
            fov_y: 74.0,
            vieworg: [0.0, 0.0, 64.0],
            viewaxis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            time: 500,
            rdflags: 0,
            ..RefDef::default()
        };
        renderer.render_scene(&refdef);
        let _ = renderer.end_frame();

        let summary = renderer.gl2_pipeline().last_frame_summary();
        assert_eq!(summary.effective_backend, RendererBackend::OpenGl2);
        assert!(
            summary.sun_cascade_count > 0,
            "3D frame under OpenGl2 should build sun shadow cascades"
        );
        assert!(
            summary.post_pass_applied,
            "3D frame under OpenGl2 with HDR+bloom should apply post-pass"
        );

        // Apply a legacy OpenGL 1.3 driver info and verify safe fallback to OpenGl1.
        renderer.apply_driver_info(&GlDriverInfo {
            vendor: "Mesa".to_owned(),
            renderer: "OldGL 1.3".to_owned(),
            version: "1.3".to_owned(),
            extensions: String::new(),
            max_texture_size: 1024,
            max_texture_units: 2,
        });
        assert_eq!(
            renderer.effective_renderer_backend(),
            RendererBackend::OpenGl1
        );
        assert!(
            renderer.gl2_pipeline().is_fallback_active(),
            "legacy driver must force safe OpenGl1 fallback"
        );
    }

    #[test]
    fn backend_cvar_parser_and_driver_capability_detection() {
        assert_eq!(
            RendererBackend::from_cvar_str("opengl2"),
            RendererBackend::OpenGl2
        );
        assert_eq!(
            RendererBackend::from_cvar_str("  OpenGL2 "),
            RendererBackend::OpenGl2
        );
        assert_eq!(
            RendererBackend::from_cvar_str("gl2"),
            RendererBackend::OpenGl2
        );
        assert_eq!(
            RendererBackend::from_cvar_str("opengl1"),
            RendererBackend::OpenGl1
        );
        assert_eq!(
            RendererBackend::from_cvar_str("unknown"),
            RendererBackend::OpenGl1
        );

        let modern = Gl2Capabilities::from_version_and_extensions(
            "4.5 (Compatibility Profile) Mesa 24.2",
            "",
        );
        assert!(modern.glsl_supported, "GL 4.5 must support GLSL");
        assert!(modern.fbo_supported, "GL 4.5 must support FBOs");
        assert!(modern.hdr_float_supported, "GL 4.5 must support HDR float");
        assert_eq!(modern.glsl_version, 330);

        let gl21 = Gl2Capabilities::from_version_and_extensions(
            "2.1 Mesa 21.0",
            "GL_ARB_framebuffer_object GL_ARB_texture_float",
        );
        assert!(gl21.glsl_supported, "GL 2.1 must support GLSL 120");
        assert_eq!(gl21.glsl_version, 120);
        assert!(gl21.fbo_supported, "GL_ARB_framebuffer_object detected");
        assert!(gl21.hdr_float_supported, "GL_ARB_texture_float detected");
    }

    #[test]
    fn settings_toggles_and_auto_exposure_adaptation() {
        let mut pipeline = Gl2FramePipeline::new();
        pipeline.set_backend(RendererBackend::OpenGl2);
        let view = test_view();
        let casters = [EntityShadowCaster {
            origin: [160.0, 0.0, 32.0],
            radius: 20.0,
            light_dir: [0.0, 0.0, 1.0],
        }];

        // Disable sun shadows, pshadows, and HDR/bloom -> zero cascades, zero pshadows, exposure 1.0.
        pipeline.set_settings(Gl2Settings {
            hdr: false,
            bloom: false,
            sun_shadows: false,
            pshadows: false,
            normal_mapping: false,
            specular_mapping: false,
            auto_exposure: false,
            pshadow_dist: 0.0,
            tone_map_exposure: 1.5,
        });
        let ldr = pipeline.begin_3d_frame(&view, 100, &casters);
        assert_eq!(
            ldr.sun_cascade_count, 0,
            "sun_shadows=false builds 0 cascades"
        );
        assert_eq!(ldr.pshadow_count, 0, "pshadows=false builds 0 pshadows");
        assert!(
            (ldr.exposure - 1.0).abs() < 1.0e-5,
            "LDR mode keeps unit exposure"
        );
        assert!(
            ldr.bloom_strength.abs() < 1.0e-6,
            "bloom_strength must be 0 in LDR mode"
        );

        // Re-enable HDR + manual exposure (auto_exposure=false).
        pipeline.set_settings(Gl2Settings {
            hdr: true,
            bloom: true,
            auto_exposure: false,
            tone_map_exposure: 1.75,
            ..Gl2Settings::default()
        });
        let manual = pipeline.begin_3d_frame(&view, 200, &casters);
        assert!(
            (manual.exposure - 1.75).abs() < 1.0e-5,
            "manual exposure should match tone_map_exposure"
        );
        assert_eq!(manual.sun_cascade_count, 3);
        assert_eq!(manual.pshadow_count, 1);

        // Re-enable auto-exposure and verify bright scene samples reduce adapted exposure over time.
        pipeline.set_settings(Gl2Settings::default());
        let first = pipeline.begin_3d_frame(&view, 300, &casters);
        let mut bright_colors = [[250, 250, 250, 255]; 4];
        pipeline.grade_stage_colors(
            StageLightingKind::WorldLightmapped,
            StageFogMode::None,
            &[[10.0, 0.0, 0.0]; 4],
            &[[0.0, 0.0, 1.0]; 4],
            view.or.origin,
            DEFAULT_SUN_DIRECTION,
            [1.0, 1.0, 1.0],
            &mut bright_colors,
        );
        let adapted = pipeline.begin_3d_frame(&view, 500, &casters);
        assert!(
            adapted.exposure < first.exposure,
            "bright frame luminance must adapt exposure downward ({} < {})",
            adapted.exposure,
            first.exposure
        );
    }

    fn build_minimal_md3_bytes() -> Vec<u8> {
        let mut buf = Vec::new();
        let header_size = 108_i32;
        let frame_size = 56_i32;
        let surf_offset = header_size + frame_size;

        // MD3 header (108 bytes).
        buf.extend_from_slice(b"IDP3");
        buf.extend_from_slice(&15_i32.to_le_bytes()); // version
        buf.extend_from_slice(&[0_u8; 64]); // name
        buf.extend_from_slice(&0_i32.to_le_bytes()); // flags
        buf.extend_from_slice(&1_i32.to_le_bytes()); // num_frames
        buf.extend_from_slice(&0_i32.to_le_bytes()); // num_tags
        buf.extend_from_slice(&1_i32.to_le_bytes()); // num_surfaces
        buf.extend_from_slice(&0_i32.to_le_bytes()); // num_skins
        buf.extend_from_slice(&header_size.to_le_bytes()); // ofs_frames
        buf.extend_from_slice(&surf_offset.to_le_bytes()); // ofs_tags
        buf.extend_from_slice(&surf_offset.to_le_bytes()); // ofs_surfaces
        let ofs_end_pos = buf.len();
        buf.extend_from_slice(&0_i32.to_le_bytes()); // ofs_end placeholder

        // 1 MD3 frame (56 bytes): mins, maxs, local_origin, radius, name[16].
        for f in [
            -16.0_f32, -16.0, -24.0, 16.0, 16.0, 24.0, 0.0, 0.0, 0.0, 32.0,
        ] {
            buf.extend_from_slice(&f.to_le_bytes());
        }
        buf.extend_from_slice(&[0_u8; 16]);

        // 1 MD3 surface: header (108) + 1 shader (68) + 1 triangle (12) + 3 st (24) + 3 verts (24).
        let surf_hdr = 108_i32;
        let ofs_shaders = surf_hdr;
        let ofs_tris = ofs_shaders + 68;
        let ofs_st = ofs_tris + 12;
        let ofs_xyz = ofs_st + 24;
        let ofs_surf_end = ofs_xyz + 24;

        buf.extend_from_slice(b"IDP3");
        let mut sname = [0_u8; 64];
        sname[..4].copy_from_slice(b"body");
        buf.extend_from_slice(&sname);
        buf.extend_from_slice(&0_i32.to_le_bytes()); // flags
        buf.extend_from_slice(&1_i32.to_le_bytes()); // num_frames
        buf.extend_from_slice(&1_i32.to_le_bytes()); // num_shaders
        buf.extend_from_slice(&3_i32.to_le_bytes()); // num_verts
        buf.extend_from_slice(&1_i32.to_le_bytes()); // num_triangles
        buf.extend_from_slice(&ofs_tris.to_le_bytes());
        buf.extend_from_slice(&ofs_shaders.to_le_bytes());
        buf.extend_from_slice(&ofs_st.to_le_bytes());
        buf.extend_from_slice(&ofs_xyz.to_le_bytes());
        buf.extend_from_slice(&ofs_surf_end.to_le_bytes());

        // 1 shader (68 bytes).
        let mut sh = [0_u8; 64];
        let shader_name = b"models/test/hero";
        sh[..shader_name.len()].copy_from_slice(shader_name);
        buf.extend_from_slice(&sh);
        buf.extend_from_slice(&0_i32.to_le_bytes());

        // 1 triangle (3 x i32).
        for idx in [0_i32, 1, 2] {
            buf.extend_from_slice(&idx.to_le_bytes());
        }

        // 3 texcoords (3 x [f32; 2]).
        for uv in [[0.0_f32, 0.0], [1.0, 0.0], [0.5, 1.0]] {
            buf.extend_from_slice(&uv[0].to_le_bytes());
            buf.extend_from_slice(&uv[1].to_le_bytes());
        }

        // 3 vertices (3 x [i16; 3] + u16 normal = 8 bytes each).
        for xyz in [[0_i16, -512, -512], [0, 512, -512], [0, 0, 512]] {
            buf.extend_from_slice(&xyz[0].to_le_bytes());
            buf.extend_from_slice(&xyz[1].to_le_bytes());
            buf.extend_from_slice(&xyz[2].to_le_bytes());
            buf.extend_from_slice(&0_u16.to_le_bytes());
        }

        let end_i32 = i32::try_from(buf.len()).unwrap_or(0);
        buf[ofs_end_pos..ofs_end_pos + 4].copy_from_slice(&end_i32.to_le_bytes());
        buf
    }

    #[test]
    fn md3_entity_in_renderer_builds_live_pshadow_and_grades_stages() {
        use crate::renderer::MemoryAssets;
        use crate::shader::ShaderRegistry;
        use crate::types::{RefEntity, RefEntityType};

        let mut assets = MemoryAssets::new();
        assets.insert("models/test/hero.md3", build_minimal_md3_bytes());
        assets.insert("models/test/hero.tga", vec![0; 18]);
        let mut renderer = Q3Renderer::with_assets(
            MockGl::new(),
            ShaderRegistry::new(),
            Box::new(assets),
            640,
            480,
        );
        renderer.set_renderer_backend(RendererBackend::OpenGl2);

        let model = renderer.register_model("models/test/hero.md3");
        assert!(model.is_valid(), "minimal test MD3 should register cleanly");

        renderer.begin_frame(StereoFrame::Center);
        renderer.clear_scene();
        let ent = RefEntity {
            re_type: RefEntityType::Model,
            h_model: model,
            origin: [160.0, 0.0, 64.0],
            axis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            shader_rgba: [255, 255, 255, 255],
            ..RefEntity::default()
        };
        renderer.add_ref_entity_to_scene(&ent);

        let refdef = RefDef {
            x: 0,
            y: 0,
            width: 640,
            height: 480,
            fov_x: 90.0,
            fov_y: 74.0,
            vieworg: [0.0, 0.0, 64.0],
            viewaxis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            time: 1000,
            rdflags: 0,
            ..RefDef::default()
        };
        renderer.render_scene(&refdef);
        let _ = renderer.end_frame();

        let summary = renderer.gl2_pipeline().last_frame_summary();
        assert_eq!(
            summary.pshadow_count, 1,
            "visible MD3 entity must generate a projected entity pshadow"
        );
        assert!(
            summary.graded_stages >= 1,
            "MD3 stage must be graded by the GL2 lighting/tone-map pipeline"
        );
        assert!(
            summary.sun_cascade_count >= 1,
            "3D frame under OpenGl2 must generate cascaded sun shadow maps"
        );
    }
}
