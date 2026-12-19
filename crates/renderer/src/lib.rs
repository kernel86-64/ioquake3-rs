//! Ported Quake III Arena renderer (`code/renderercommon`, `code/renderergl1`).

pub mod animation;
pub mod bsp_vis;
pub mod curve;
pub mod effects;
pub mod flares;
pub mod font;
pub mod frustum;
pub mod gl2_fbo;
pub mod gl2_math;
pub mod gl2_pipeline;
pub mod gl2_shadows;
pub mod gl2_vbo;
pub mod gl_state;
pub mod image_loaders;
pub mod image_proc;
pub mod light;
pub mod marks;
pub mod model;
pub mod noise;
pub mod r_cmds;
pub mod renderer;
pub mod scene;
pub mod shade_calc;
pub mod shader;
pub mod shadows;
pub mod skin_tags;
pub mod sky;
pub mod sky_portal;
pub mod tess;
pub mod types;
pub mod video_map_player;
pub mod world;

pub use flares::FlareConfig;
pub use gl_state::MultisampleMode;
pub use gl2_pipeline::{
    EntityShadowCaster, Gl2Capabilities, Gl2FramePipeline, Gl2FrameSummary, Gl2Settings,
    RendererBackend, StageFogMode, StageLightingKind,
};
pub use renderer::{
    AssetSource, DynamicLightMode, EmptyAssets, FullscreenMode, MemoryAssets, Q3Renderer,
    RenderFrameStats, ShadowRenderMode, SkyRenderMode, VertexLightMode,
};
pub use types::*;
